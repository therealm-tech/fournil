use domain::config::Component;
use domain::event::{Cause, EventKind, MessagePosted, Payload, Source, TicketEscalated};
use domain::repo::RepoRef;
use domain::ticket::{IssueNumber, TicketId};
use sqlx::Connection as _;

use super::*;
use crate::testing::as_component;
use crate::wakeups::POLL;

fn escalated_for(issue: u64, reason: &str) -> NewEvent {
    let ticket = TicketId {
        repo: RepoRef::new("github.com", "acme/shop"),
        issue: IssueNumber(issue),
    };
    NewEvent::new(
        Source::Scheduler,
        "2026-12-13T10:00:00Z".parse().unwrap(),
        &Cause::start(),
        TicketEscalated {
            ticket: (&ticket).into(),
            run_id: None,
            reason: reason.into(),
        },
    )
}

fn escalated(issue: u64) -> NewEvent {
    escalated_for(issue, "attempts spent")
}

fn posted() -> NewEvent {
    let ticket = TicketId {
        repo: RepoRef::new("github.com", "acme/shop"),
        issue: IssueNumber(1),
    };
    NewEvent::new(
        Source::Broker,
        "2026-12-13T10:00:00Z".parse().unwrap(),
        &Cause::start(),
        MessagePosted {
            ticket: (&ticket).into(),
            workspace_id: None,
            projects: vec!["shop".into()],
            run_id: "r1".into(),
            role: "author".into(),
            text: "currency becomes required".into(),
        },
    )
}

fn document(event: &StoredEvent) -> Value {
    serde_json::from_str(&event.document).unwrap()
}

fn ids(events: &[StoredEvent]) -> Vec<String> {
    events
        .iter()
        .map(|e| document(e)["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Appends `count` events; returns their ids in the order it did.
async fn append_all(log: PgEventLog, count: u64) -> Vec<String> {
    let mut ids = Vec::new();
    for issue in 0..count {
        ids.push(log.append(&escalated(issue)).await.unwrap().to_string());
    }
    ids
}

/// Follows the log from its start until it read `count` events.
async fn follow(log: PgEventLog, count: usize) -> Vec<String> {
    let mut appends = log.appends().await.unwrap();
    let mut position = Position::default();
    let mut read = Vec::new();
    while read.len() < count {
        let events = log.after(position).await.unwrap();
        match events.last() {
            Some(last) => position = last.position,
            None => {
                appends.wait().await;
            }
        }
        read.extend(ids(&events));
    }
    read
}

#[sqlx::test]
async fn reads_every_event_two_connections_append_once_and_in_order(pool: PgPool) {
    let writers = [
        PgEventLog::new(as_component(&pool, Component::Scheduler).await),
        PgEventLog::new(as_component(&pool, Component::Scheduler).await),
    ];
    let [one, other] = writers;
    let ui = PgEventLog::new(as_component(&pool, Component::Ui).await);

    let (first, second, read) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(
            append_all(one, 25),
            append_all(other, 25),
            follow(ui.clone(), 50)
        )
    })
    .await
    .unwrap();

    let stored = ids(&ui.after(Position::default()).await.unwrap());
    assert_eq!(read, stored);
    let of = |ids: &[String]| {
        read.iter()
            .filter(|id| ids.contains(id))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(of(&first), first);
    assert_eq!(of(&second), second);
}

#[sqlx::test]
async fn stores_no_event_ahead_of_one_still_being_appended(pool: PgPool) {
    let log = PgEventLog::new(pool.clone());
    let mut slow = pool.begin().await.unwrap();
    let document = serde_json::to_value(escalated(1).stored(EventId::generate())).unwrap();
    sqlx::query(include_str!("../../queries/event_log/append.sql"))
        .bind(&document)
        .execute(&mut *slow)
        .await
        .unwrap();
    let ahead = tokio::spawn({
        let log = log.clone();
        async move { log.append(&escalated(2)).await }
    });

    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(log.after(Position::default()).await.unwrap(), []);
    slow.commit().await.unwrap();
    let second = ahead.await.unwrap().unwrap();
    assert_eq!(
        ids(&log.after(Position::default()).await.unwrap()),
        [
            document["id"].as_str().unwrap().to_owned(),
            second.to_string()
        ]
    );
}

#[sqlx::test]
async fn wakes_a_reader_as_soon_as_an_event_is_appended(pool: PgPool) {
    let log = PgEventLog::new(pool);
    let mut appends = log.appends().await.unwrap();
    log.append(&escalated(1)).await.unwrap();

    let woken = tokio::time::timeout(POLL / 2, appends.wait()).await;

    assert!(woken.is_ok(), "no notification");
}

#[sqlx::test]
async fn wakes_a_reader_whose_connection_the_server_ended(pool: PgPool) {
    let log = PgEventLog::new(pool.clone());
    let mut appends = log.appends().await.unwrap();
    let mut other = sqlx::PgConnection::connect_with(&pool.connect_options())
        .await
        .unwrap();
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE datname = current_database() AND query LIKE 'LISTEN%'",
    )
    .execute(&mut other)
    .await
    .unwrap();
    // The end of the connection, then a wait that listens again.
    appends.wait().await;
    appends.wait().await;
    log.append(&escalated(1)).await.unwrap();

    let woken = tokio::time::timeout(POLL / 2, appends.wait()).await;

    assert!(woken.is_ok(), "no notification");
}

#[sqlx::test]
async fn reads_back_the_event_it_stored_under_the_id_it_returned(pool: PgPool) {
    let log = PgEventLog::new(pool);
    let event = escalated(1);

    let id = log.append(&event).await.unwrap();

    let stored = log.after(Position::default()).await.unwrap().remove(0);
    assert_eq!(id.0.get_version_num(), 7);
    assert_eq!(stored.event(), Some(event.stored(id)));
}

#[sqlx::test]
async fn stores_an_event_whose_text_holds_a_nul(pool: PgPool) {
    let log = PgEventLog::new(pool);

    let appended = log.append(&escalated_for(1, "a\0b")).await;

    assert!(appended.is_ok(), "{appended:?}");
    let stored = log.after(Position::default()).await.unwrap();
    assert_eq!(document(&stored[0])["data"]["reason"], "a\u{FFFD}b");
}

#[sqlx::test]
async fn reads_the_events_of_the_types_asked_for_and_the_position_to_go_on_from(pool: PgPool) {
    const POSTED: &[&str] = &["tech.therealm.fournil.message.posted"];
    let log = PgEventLog::new(pool);
    log.append(&escalated(1)).await.unwrap();
    let message = posted();
    let id = log.append(&message).await.unwrap();

    let (events, position) = log.since(Position::default(), POSTED).await.unwrap();

    assert_eq!(events, [message.stored(id)]);
    assert_eq!(
        log.since(position, POSTED).await.unwrap(),
        (Vec::new(), position)
    );
}

#[sqlx::test]
async fn skips_an_event_it_cannot_read_and_goes_on_past_it(pool: PgPool) {
    const ESCALATED: &[&str] = &["tech.therealm.fournil.ticket.escalated"];
    let log = PgEventLog::new(pool.clone());
    sqlx::query(include_str!("../../queries/event_log/append.sql"))
        .bind(serde_json::json!({
            "id": EventId::generate().to_string(),
            "type": ESCALATED[0],
        }))
        .execute(&pool)
        .await
        .unwrap();
    log.append(&escalated(1)).await.unwrap();

    let (events, _) = log.since(Position::default(), ESCALATED).await.unwrap();

    assert!(
        matches!(
            events.as_slice(),
            [Event {
                payload: Payload::Known(EventKind::TicketEscalated(_)),
                ..
            }]
        ),
        "{events:?}"
    );
}

#[sqlx::test]
async fn starts_a_new_consumer_at_the_end_of_the_log(pool: PgPool) {
    let log = PgEventLog::new(as_component(&pool, Component::Scheduler).await);
    log.append(&escalated(1)).await.unwrap();

    let cursor = log.cursor("notifier").await.unwrap();

    assert_eq!(log.after(cursor).await.unwrap(), []);
}

#[sqlx::test]
async fn keeps_a_consumer_where_it_stood(pool: PgPool) {
    let log = PgEventLog::new(as_component(&pool, Component::Scheduler).await);
    let before = log.cursor("notifier").await.unwrap();
    log.append(&escalated(1)).await.unwrap();

    let after = log.cursor("notifier").await.unwrap();

    assert_eq!(after, before);
}

#[sqlx::test]
async fn lets_an_event_be_claimed_once(pool: PgPool) {
    let log = PgEventLog::new(as_component(&pool, Component::Scheduler).await);
    let cursor = log.cursor("notifier").await.unwrap();
    log.append(&escalated(1)).await.unwrap();
    let event = log.after(cursor).await.unwrap().remove(0);

    let claims = [
        log.claim("notifier", event.position).await.unwrap(),
        log.claim("notifier", event.position).await.unwrap(),
    ];

    assert_eq!(claims, [true, false]);
}

#[sqlx::test]
async fn lets_the_publisher_append(pool: PgPool) {
    let publisher = PgEventLog::new(as_component(&pool, Component::Publisher).await);

    let appended = publisher.append(&escalated(1)).await;

    assert!(appended.is_ok(), "{appended:?}");
}

#[sqlx::test]
async fn refuses_the_writers_to_change_the_log_or_to_choose_a_place_in_it(pool: PgPool) {
    let scheduler = as_component(&pool, Component::Scheduler).await;
    PgEventLog::new(scheduler.clone())
        .append(&escalated(1))
        .await
        .unwrap();
    let statements = [
        "UPDATE event_log SET cloudevent = '{}'",
        "DELETE FROM event_log",
        "TRUNCATE event_log",
        "INSERT INTO event_log (seq, cloudevent) OVERRIDING SYSTEM VALUE VALUES (99, '{}')",
    ];

    for statement in statements {
        let refused = sqlx::query(statement).execute(&scheduler).await;

        assert!(
            matches!(&refused, Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42501")),
            "{statement}: {refused:?}"
        );
    }
}

#[sqlx::test]
async fn goes_on_past_a_document_no_reader_can_parse(pool: PgPool) {
    let log = PgEventLog::new(pool.clone());
    let nested = format!("{}{}", "[".repeat(200), "]".repeat(200));
    for data in ["1e400", nested.as_str()] {
        let id = EventId::generate();
        let document = format!(r#"{{"id": "{id}", "type": "x", "data": {data}}}"#);
        sqlx::query("INSERT INTO event_log (cloudevent) VALUES ($1::jsonb)")
            .bind(document)
            .execute(&pool)
            .await
            .unwrap();
    }
    let readable = escalated(1);
    let id = log.append(&readable).await.unwrap();

    let read = log.after(Position::default()).await.unwrap();

    let events: Vec<_> = read.iter().filter_map(StoredEvent::event).collect();
    assert_eq!(events, [readable.stored(id)]);
}

#[sqlx::test]
async fn stores_once_a_document_inserted_again(pool: PgPool) {
    let log = PgEventLog::new(as_component(&pool, Component::Scheduler).await);
    let document = serde_json::to_value(escalated(1).stored(EventId::generate())).unwrap();
    log.insert(&document).await.unwrap();

    let again = log.insert(&document).await;

    assert!(again.is_ok(), "{again:?}");
    assert_eq!(log.after(Position::default()).await.unwrap().len(), 1);
}

#[sqlx::test]
async fn fails_an_append_rather_than_hang_when_another_role_keeps_the_lock(pool: PgPool) {
    let ui = as_component(&pool, Component::Ui).await;
    let log = PgEventLog::new(as_component(&pool, Component::Scheduler).await);
    let document = serde_json::to_value(escalated(1).stored(EventId::generate())).unwrap();
    let mut keeper = ui.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(7381247448471859047)")
        .execute(&mut *keeper)
        .await
        .unwrap();

    let refused = log.insert(&document).await.unwrap_err();

    let database = refused.downcast_ref::<sqlx::Error>().unwrap();
    assert!(
        matches!(database, sqlx::Error::Database(e) if e.code().as_deref() == Some("55P03")),
        "{database:?}"
    );
}
