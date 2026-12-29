use domain::config::Component;
use domain::event::{Payload, TicketMoved};
use domain::ports::event_log::{EventHistory as _, EventLog as _, Position};
use domain::ports::runner::Runs as _;

use sqlx::postgres::PgSslMode;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch::{self, Receiver};

use super::*;
use crate::Database;
use crate::credentials::OpeningKey;
use crate::event_log::PgEventLog;
use crate::testing::{announcement, as_component, run_spec};

const MOST: i64 = 10;

fn acme() -> Uuid {
    Uuid::from_u128(1)
}

fn token(run: &str) -> TokenDigest {
    let mut digest = [0; 32];
    digest[..run.len()].copy_from_slice(run.as_bytes());
    digest
}

fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github.com", "acme/shop"),
        issue: IssueNumber(issue),
    }
}

fn grant_in(projects: &[&str], run: &str, issue: u64) -> Grant {
    Grant {
        workspace: acme(),
        projects: projects.iter().map(|p| (*p).to_owned()).collect(),
        ticket: ticket(issue),
        run: RunId(run.into()),
        role: Role::Author,
    }
}

fn grant(run: &str, issue: u64) -> Grant {
    grant_in(&["shop"], run, issue)
}

fn texts(messages: &[BrokerMessage]) -> Vec<&str> {
    messages.iter().map(|m| m.text.as_str()).collect()
}

/// The accesses and the messages as the scheduler and a replica of the broker reach them.
struct Roles {
    owner: PgPool,
    scheduler: Broker,
    replica: Broker,
}

impl Roles {
    async fn on(pool: &PgPool) -> Self {
        Self {
            owner: pool.clone(),
            scheduler: Broker::new(as_component(pool, Component::Scheduler).await),
            replica: Broker::new(as_component(pool, Component::Broker).await),
        }
    }

    /// Opens the access of a run, then asks for the run, as the scheduler does.
    async fn admit(&self, grant: &Grant) -> Vec<BrokerMessage> {
        let unread = self.scheduler.open(grant, &token(&grant.run.0)).await;
        self.file(&grant.run.0, grant.ticket.issue.0).await;
        unread.unwrap()
    }

    async fn file(&self, run: &str, issue: u64) {
        let key = OpeningKey::generate();
        let runs = Database::from_pool(self.owner.clone()).runs();
        let spec = run_spec(run, issue);
        runs.sealed_to(key.sealing_key().clone())
            .start(&spec, &announcement(&spec), &Cause::start())
            .await
            .unwrap();
    }

    async fn end(&self, run: &str) {
        sqlx::query("UPDATE runs SET ended_at = now(), encapsulated_key = NULL, ciphertext = NULL WHERE run_id = $1")
            .bind(run)
            .execute(&self.owner)
            .await
            .unwrap();
    }

    async fn forget(&self, run: &str) {
        sqlx::query("DELETE FROM runs WHERE run_id = $1")
            .bind(run)
            .execute(&self.owner)
            .await
            .unwrap();
    }

    async fn cancel(&self, run: &str) {
        sqlx::query("UPDATE runs SET cancel_asked_at = now() WHERE run_id = $1")
            .bind(run)
            .execute(&self.owner)
            .await
            .unwrap();
    }

    /// Makes the access of a run old enough to be swept.
    async fn age(&self, run: &str) {
        sqlx::query(
            "UPDATE broker_access SET opened_at = now() - interval '1 hour' WHERE run_id = $1",
        )
        .bind(run)
        .execute(&self.owner)
        .await
        .unwrap();
    }

    async fn post(&self, grant: &Grant, text: &str) -> EventId {
        match self.replica.post(grant, text, MOST).await.unwrap() {
            Answer::Done(id) => id,
            other => panic!("{other:?}"),
        }
    }

    async fn read(&self, grant: &Grant) -> Vec<BrokerMessage> {
        match self.replica.deliver(grant).await.unwrap() {
            Answer::Done(messages) => messages,
            other => panic!("{other:?}"),
        }
    }

    async fn readings(&self) -> Vec<MessageRead> {
        const READ: &[&str] = &["tech.therealm.fournil.message.read"];
        let log = PgEventLog::new(self.owner.clone());
        let (events, _) = log.since(Position::default(), READ).await.unwrap();
        events
            .into_iter()
            .filter_map(|event| match event.payload {
                Payload::Known(EventKind::MessageRead(read)) => Some(read),
                _ => None,
            })
            .collect()
    }
}

#[sqlx::test]
async fn admits_a_run_asked_for_by_the_digest_of_its_token(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let grant = grant_in(&["payments", "shop"], "r1", 1);
    roles.admit(&grant).await;

    let admitted = roles.replica.admitted(&token("r1")).await.unwrap();

    assert_eq!(admitted, Some(grant));
}

#[sqlx::test]
async fn admits_no_token_it_does_not_know(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.admit(&grant("r1", 1)).await;

    let admitted = roles.replica.admitted(&token("r2")).await.unwrap();

    assert_eq!(admitted, None);
}

#[sqlx::test]
async fn admits_no_run_that_was_never_asked_for(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let opened = roles.scheduler.open(&grant("r1", 1), &token("r1")).await;
    opened.unwrap();

    let admitted = roles.replica.admitted(&token("r1")).await.unwrap();

    assert_eq!(admitted, None);
}

#[sqlx::test]
async fn admits_no_run_that_ended(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.admit(&grant("r1", 1)).await;
    roles.end("r1").await;

    let admitted = roles.replica.admitted(&token("r1")).await.unwrap();

    assert_eq!(admitted, None);
}

#[sqlx::test]
async fn admits_no_run_being_stopped(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.admit(&grant("r1", 1)).await;
    roles.cancel("r1").await;

    let admitted = roles.replica.admitted(&token("r1")).await.unwrap();

    assert_eq!(admitted, None);
}

#[sqlx::test]
async fn logs_no_message_after_the_end_of_its_run(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let author = grant("r1", 1);
    roles.admit(&author).await;
    let mut end = pool.begin().await.unwrap();
    sqlx::query("UPDATE runs SET ended_at = now(), encapsulated_key = NULL, ciphertext = NULL")
        .execute(&mut *end)
        .await
        .unwrap();
    let ending = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        end.commit().await.unwrap();
    };

    let (posted, ()) = tokio::join!(roles.replica.post(&author, "late", MOST), ending);

    assert_eq!(posted.unwrap(), Answer::Ended);
}

#[sqlx::test]
async fn refuses_a_post_of_a_run_that_ended_since_its_token_was_checked(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let author = grant("r1", 1);
    roles.admit(&author).await;
    roles.end("r1").await;

    let posted = roles.replica.post(&author, "late", MOST).await.unwrap();

    assert_eq!(posted, Answer::Ended);
}

#[sqlx::test]
async fn hands_a_message_to_the_other_tickets_of_the_project_once(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let (author, reader) = (grant("r1", 1), grant("r2", 2));
    roles.admit(&author).await;
    roles.admit(&reader).await;
    roles.post(&author, "currency is required").await;

    let first = roles.read(&reader).await;
    let second = roles.read(&reader).await;

    assert_eq!(texts(&first), ["currency is required"]);
    assert_eq!(first[0].from, ticket(1));
    assert_eq!(texts(&second), [""; 0]);
}

#[sqlx::test]
async fn hands_a_ticket_none_of_its_own_messages(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let author = grant("r1", 1);
    roles.admit(&author).await;
    roles.post(&author, "mine").await;

    let read = roles.read(&author).await;

    assert_eq!(texts(&read), [""; 0]);
}

#[sqlx::test]
async fn keeps_a_message_from_a_run_of_another_project(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let (author, reader) = (grant("r1", 1), grant_in(&["blog"], "r2", 2));
    roles.admit(&author).await;
    roles.admit(&reader).await;
    roles.post(&author, "currency is required").await;

    let read = roles.read(&reader).await;

    assert_eq!(texts(&read), [""; 0]);
}

#[sqlx::test]
async fn keeps_a_message_from_a_run_of_another_workspace(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let author = grant("r1", 1);
    let reader = Grant {
        workspace: Uuid::from_u128(2),
        ..grant("r2", 2)
    };
    roles.admit(&author).await;
    roles.admit(&reader).await;
    roles.post(&author, "currency is required").await;

    let read = roles.read(&reader).await;

    assert_eq!(texts(&read), [""; 0]);
}

#[sqlx::test]
async fn hands_a_message_two_projects_share_once(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let both = &["payments", "shop"];
    let (author, reader) = (grant_in(both, "r1", 1), grant_in(both, "r2", 2));
    roles.admit(&author).await;
    roles.admit(&reader).await;
    roles.post(&author, "currency is required").await;

    let read = roles.read(&reader).await;

    assert_eq!(texts(&read), ["currency is required"]);
}

#[sqlx::test]
async fn lets_no_project_crowd_out_the_messages_of_another(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let reader = grant_in(&["payments", "shop"], "r0", 9);
    roles.admit(&reader).await;
    let payments = grant_in(&["payments"], "r1", 1);
    roles.admit(&payments).await;
    roles.post(&payments, "currency is required").await;
    for (run, issue) in [("r2", 2), ("r3", 3), ("r4", 4)] {
        let noisy = grant(run, issue);
        roles.admit(&noisy).await;
        for n in 0..8 {
            roles.post(&noisy, &format!("{run} {n}")).await;
        }
    }

    let read = roles.read(&reader).await;

    let mut expected = vec!["currency is required".to_owned()];
    expected.extend((4..8).map(|n| format!("r2 {n}")));
    expected.extend((0..8).map(|n| format!("r3 {n}")));
    expected.extend((0..8).map(|n| format!("r4 {n}")));
    assert_eq!(texts(&read), expected);
}

/// The event that says the ticket was let go.
fn gone(issue: u64) -> NewEvent {
    NewEvent::new(
        Source::Scheduler,
        jiff::Timestamp::now(),
        &Cause::start(),
        TicketMoved {
            ticket: (&ticket(issue)).into(),
            run_id: None,
            version: 1,
            from: "merging".into(),
            trigger: "merged".into(),
            to: None,
        },
    )
}

/// Logs that the ticket was let go.
async fn let_go(pool: &PgPool, issue: u64) {
    PgEventLog::new(pool.clone())
        .append(&gone(issue))
        .await
        .unwrap();
}

#[sqlx::test]
async fn drops_the_messages_a_ticket_posted_before_it_was_let_go(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let (author, reader) = (grant("r1", 1), grant("r2", 2));
    roles.admit(&author).await;
    roles.admit(&reader).await;
    roles.post(&author, "before").await;
    let_go(&pool, 1).await;
    roles.post(&author, "after").await;

    let read = roles.read(&reader).await;

    assert_eq!(texts(&read), ["after"]);
}

#[sqlx::test]
async fn keeps_as_many_messages_of_a_ticket_as_another_can_receive(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    for run in ["r1", "r2", "r3"] {
        let author = grant(run, 1);
        roles.admit(&author).await;
        for n in 0..MOST {
            roles.post(&author, &format!("{run} {n}")).await;
        }
        roles.end(run).await;
    }

    let kept: Vec<String> = sqlx::query_scalar("SELECT message FROM live_messages ORDER BY seq")
        .fetch_all(&pool)
        .await
        .unwrap();

    assert_eq!(kept.len(), usize::try_from(WINDOW).unwrap());
    assert_eq!(kept[0], "r2 0");
}

#[sqlx::test]
async fn hands_a_message_logged_while_a_ticket_had_one_project(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let reader = grant("r2", 2);
    roles.admit(&reader).await;
    sqlx::query("INSERT INTO event_log (cloudevent) VALUES ($1)")
        .bind(serde_json::json!({
            "id": EventId::generate(),
            "source": "/fournil/broker",
            "type": "tech.therealm.fournil.message.posted",
            "time": "2026-12-13T10:00:00Z",
            "data": {
                "forge": "github.com", "repository": "acme/shop", "issue": 1,
                "workspaceId": acme(), "project": "shop", "runId": "r1", "role": "author",
                "text": "currency is required",
            },
        }))
        .execute(&pool)
        .await
        .unwrap();

    let read = roles.read(&reader).await;

    assert_eq!(texts(&read), ["currency is required"]);
}

#[sqlx::test]
async fn posts_no_more_than_the_run_may_when_it_posts_at_once(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let author = grant("r1", 1);
    roles.admit(&author).await;

    let post = || roles.replica.post(&author, "fact", 2);
    let answers = tokio::join!(post(), post(), post(), post());

    let answers = [answers.0, answers.1, answers.2, answers.3].map(Result::unwrap);
    let done = answers.iter().filter(|a| matches!(a, Answer::Done(_)));
    assert_eq!(done.count(), 2, "{answers:?}");
}

#[sqlx::test]
async fn hands_a_message_once_to_a_run_that_reads_twice_at_once(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let (author, reader) = (grant("r1", 1), grant("r2", 2));
    roles.admit(&author).await;
    roles.admit(&reader).await;
    roles.post(&author, "currency is required").await;

    let (one, other) = tokio::join!(roles.read(&reader), roles.read(&reader));

    assert_eq!(one.len() + other.len(), 1);
}

/// A reader admitted once a message waited for its ticket.
async fn handed(roles: &Roles) -> (Grant, Vec<BrokerMessage>) {
    let (author, reader) = (grant("r1", 1), grant("r2", 2));
    roles.admit(&author).await;
    roles.post(&author, "currency is required").await;
    let unread = roles.admit(&reader).await;
    (reader, unread)
}

#[sqlx::test]
async fn hands_a_run_what_its_ticket_has_not_read_as_it_opens(pool: PgPool) {
    let roles = Roles::on(&pool).await;

    let (reader, unread) = handed(&roles).await;

    assert_eq!(texts(&unread), ["currency is required"]);
    assert_eq!(texts(&roles.read(&reader).await), [""; 0]);
}

#[sqlx::test]
async fn records_what_a_run_was_handed_once_it_started(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let (reader, unread) = handed(&roles).await;
    assert_eq!(roles.readings().await, []);

    roles.scheduler.started(&reader.run).await.unwrap();
    roles.scheduler.started(&reader.run).await.unwrap();

    assert_eq!(
        roles.readings().await,
        [reading(&reader, vec![unread[0].id])]
    );
    assert_eq!(texts(&roles.read(&reader).await), [""; 0]);
}

#[sqlx::test]
async fn hands_the_messages_again_after_a_run_that_never_started(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let (reader, _) = handed(&roles).await;
    roles.end("r2").await;
    roles.forget("r2").await;

    let unread = roles.admit(&grant("r3", reader.ticket.issue.0)).await;

    assert_eq!(texts(&unread), ["currency is required"]);
}

#[sqlx::test]
async fn sweeps_the_accesses_of_no_run_that_is_still_filed(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.admit(&grant("r1", 1)).await;
    roles.admit(&grant("r2", 2)).await;
    roles.end("r1").await;
    let never_filed = roles.scheduler.open(&grant("r3", 3), &token("r3")).await;
    never_filed.unwrap();

    roles.age("r3").await;
    let just_opened = roles.scheduler.open(&grant("r4", 4), &token("r4")).await;
    just_opened.unwrap();

    let swept = roles.scheduler.sweep().await.unwrap();

    let left: Vec<String> = sqlx::query_scalar("SELECT run_id FROM broker_access ORDER BY 1")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        (swept, left),
        (1, ["r1", "r2", "r4"].map(String::from).to_vec())
    );
}

/// The broker's role as someone who took the broker over would use it.
async fn refused(roles: &Roles, document: serde_json::Value) -> bool {
    let inserted = sqlx::query(include_str!("../../queries/broker/append.sql"))
        .bind(document)
        .execute(&roles.replica.pool)
        .await;
    // `with_check_option_violation`
    matches!(&inserted, Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("44000"))
}

fn message(grant: &Grant) -> MessagePosted {
    MessagePosted {
        ticket: (&grant.ticket).into(),
        workspace_id: Some(grant.workspace),
        projects: grant.projects.clone(),
        run_id: grant.run.0.clone(),
        role: "author".into(),
        text: "forged".into(),
    }
}

fn document(grant: &Grant) -> serde_json::Value {
    let event = NewEvent::new(
        Source::Broker,
        jiff::Timestamp::now(),
        &Cause::start(),
        message(grant),
    );
    serde_json::to_value(event.stored(EventId::generate())).unwrap()
}

#[sqlx::test]
async fn lets_the_broker_s_role_log_nothing_but_messages_of_the_runs_in_flight(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let author = grant("r1", 1);
    roles.admit(&author).await;
    roles.admit(&grant("over", 3)).await;
    roles.end("over").await;
    let with = |change: fn(&mut Grant)| {
        let mut grant = author.clone();
        change(&mut grant);
        document(&grant)
    };
    let mut another_type = document(&author);
    another_type["type"] = "tech.therealm.fournil.ticket.escalated".into();
    let mut another_source = document(&author);
    another_source["source"] = "/fournil/scheduler".into();
    let mut another_role = document(&author);
    another_role["data"]["role"] = "reviewer".into();
    let mut too_long = document(&author);
    too_long["data"]["text"] = "x".repeat(6145).into();
    let mut no_time = document(&author);
    no_time["time"] = "junk".into();
    let mut endless = document(&author);
    endless["time"] = "infinity".into();
    let mut reading_elsewhere = document(&author);
    reading_elsewhere["type"] = "tech.therealm.fournil.message.read".into();
    reading_elsewhere["data"]["workspaceId"] = Uuid::from_u128(2).to_string().into();
    let cases = [
        ("another type", another_type),
        ("another source", another_source),
        ("an unknown run", with(|g| g.run = RunId("r9".into()))),
        ("another ticket", with(|g| g.ticket.issue = IssueNumber(2))),
        (
            "another project",
            with(|g| g.projects = vec!["blog".into()]),
        ),
        (
            "another workspace",
            with(|g| g.workspace = Uuid::from_u128(2)),
        ),
        ("a run that ended", document(&grant("over", 3))),
        ("another role", another_role),
        ("a text too long", too_long),
        ("a time that is none", no_time),
        ("a time without end", endless),
        ("a reading of another workspace", reading_elsewhere),
    ];

    for (case, document) in cases {
        assert!(refused(&roles, document).await, "{case}");
    }
    assert!(!refused(&roles, document(&author)).await);
}

#[sqlx::test]
async fn lets_the_broker_s_role_post_no_more_than_a_run_may(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let author = grant("r1", 1);
    roles.admit(&author).await;
    for _ in 0..MOST {
        assert!(!refused(&roles, document(&author)).await);
    }

    assert!(refused(&roles, document(&author)).await);
}

#[sqlx::test]
async fn counts_the_messages_of_a_run_under_no_older_snapshot(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let author = grant("r1", 1);
    roles.admit(&author).await;
    let begin = "BEGIN ISOLATION LEVEL REPEATABLE READ";
    let mut tx = roles.replica.pool.begin_with(begin).await.unwrap();

    let posted = append(&mut tx, AS_BROKER, message(&author)).await;

    assert!(matches!(&posted, Err(error) if super::refused(error)));
}

/// Whether `component` can put the trigger function `function` on a table of its own, where it
/// would write with the owner's rights.
async fn hijacks(pool: &PgPool, component: Component, function: &str) -> bool {
    let role = as_component(pool, component).await;
    let mut tx = role.begin().await.unwrap();
    sqlx::query("CREATE TEMP TABLE bait (seq bigint, id uuid, cloudevent jsonb)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let trigger = format!(
        "CREATE TRIGGER hijack AFTER INSERT ON bait \
         FOR EACH ROW EXECUTE FUNCTION public.{function}()"
    );
    sqlx::query(sqlx::AssertSqlSafe(trigger))
        .execute(&mut *tx)
        .await
        .is_ok()
}

#[sqlx::test]
async fn lets_no_role_run_the_owner_s_trigger_functions_on_a_table_of_its_own(pool: PgPool) {
    let functions: Vec<String> = sqlx::query_scalar(
        "SELECT proname::text FROM pg_proc \
         WHERE prosecdef AND pronamespace = 'public'::regnamespace ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        functions,
        ["broker_events_append", "event_log_keep_live_messages"]
    );

    for component in Component::ALL {
        for function in &functions {
            assert!(
                !hijacks(&pool, component, function).await,
                "{component}: {function}"
            );
        }
    }
}

#[sqlx::test]
async fn shows_the_broker_s_role_no_message_no_run_may_read(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let author = grant_in(&["blog"], "r1", 1);
    roles.admit(&author).await;
    roles.post(&author, "of a project no run is in").await;
    roles.end("r1").await;
    roles.admit(&grant("r2", 2)).await;

    let shown: Vec<String> = sqlx::query_scalar("SELECT message FROM broker_messages")
        .fetch_all(&roles.replica.pool)
        .await
        .unwrap();

    assert_eq!(shown, [""; 0]);
}

/// A pool whose client loses the network as it sends the statement holding `cut_at`: nothing more
/// reaches the server, and no connection closes. The receiver says when.
async fn losing_the_network(pool: &PgPool, cut_at: &'static [u8]) -> (PgPool, Receiver<bool>) {
    let options = (*pool.connect_options()).clone();
    let server = format!("{}:{}", options.get_host(), options.get_port());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (lost, is_lost) = watch::channel(false);
    tokio::spawn(async move {
        loop {
            let (client, _) = listener.accept().await.unwrap();
            let upstream = TcpStream::connect(&server).await.unwrap();
            let (mut from_client, mut to_client) = client.into_split();
            let (mut from_server, mut to_server) = upstream.into_split();
            tokio::spawn(async move { tokio::io::copy(&mut from_server, &mut to_client).await });
            let lost = lost.clone();
            tokio::spawn(async move {
                let mut sent = vec![0; 65536];
                loop {
                    let read = from_client.read(&mut sent).await.unwrap();
                    if sent[..read]
                        .windows(cut_at.len())
                        .any(|part| part == cut_at)
                    {
                        lost.send_replace(true);
                        // Held open, and silent from here on.
                        return std::future::pending::<()>().await;
                    }
                    if read == 0 || to_server.write_all(&sent[..read]).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    let through = options
        .host("127.0.0.1")
        .port(port)
        .ssl_mode(PgSslMode::Disable);
    (
        PgPoolOptions::new().connect_with(through).await.unwrap(),
        is_lost,
    )
}

#[sqlx::test]
async fn frees_the_log_of_a_scheduler_that_lost_the_network_before_its_commit(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.admit(&grant("r1", 1)).await;
    roles.post(&grant("r1", 1), "currency is required").await;
    roles.admit(&grant("r2", 2)).await;
    let scheduler = as_component(&pool, Component::Scheduler).await;
    let log = PgEventLog::new(scheduler.clone());
    let clearing = include_str!("../../queries/broker/clear_handed.sql");
    let (cut_off, mut lost) = losing_the_network(&scheduler, clearing.trim().as_bytes()).await;
    let cut_off = Broker::new(cut_off);
    let started = tokio::spawn(async move { cut_off.started(&RunId("r2".into())).await });
    tokio::time::timeout(Duration::from_secs(30), lost.wait_for(|lost| *lost))
        .await
        .expect("the network was never lost")
        .unwrap();
    let held: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND granted AND database \
         = (SELECT oid FROM pg_database WHERE datname = current_database()))",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(held, "the log was not locked");
    let other = gone(3);

    let appended = tokio::time::timeout(Duration::from_secs(30), async {
        while log.append(&other).await.is_err() {}
    })
    .await;

    started.abort();
    assert!(appended.is_ok(), "the log stayed locked");
}
