use domain::config::Component;
use domain::repository::Usage;
use domain::ticket::TicketState;
use uuid::Uuid;

use super::*;
use crate::accounts::Accounts;
use crate::repositories::Repositories;
use crate::testing::{as_component, attach, record_pass};
use crate::workspaces::Workspaces;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

fn at(minute: i64) -> Timestamp {
    "2026-12-20T00:00:00Z".parse::<Timestamp>().unwrap() + jiff::SignedDuration::from_mins(minute)
}

/// A workspace that holds `acme/shop`.
async fn acme(pool: &PgPool) -> Uuid {
    let owner = Accounts::new(pool.clone())
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user
        .id;
    let workspaces = Workspaces::new(pool.clone());
    let acme = workspaces
        .create("acme", "Acme", owner, &[])
        .await
        .unwrap()
        .id;
    attach(
        pool,
        acme,
        &RepoRef::new("github.com", "acme/shop"),
        Usage::Managed,
        at(0),
    )
    .await;
    acme
}

/// The observations, as the scheduler's role reaches them.
async fn observations(pool: &PgPool) -> Observations {
    Observations::new(as_component(pool, Component::Scheduler).await)
}

fn ticket(path: &str, issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github.com", path),
        issue: IssueNumber(issue),
    }
}

fn running(path: &str, issue: u64) -> TicketRecord {
    TicketRecord {
        ticket: ticket(path, issue),
        title: "Add a cart".into(),
        tracked: Some(Tracked {
            state: TicketState::Running,
            ready_by: Some("ada".into()),
            ready_at: Some(at(1)),
            depends_on: vec![ticket("acme/shop", 7)],
            profiles: vec!["fast".into()],
            labels: vec!["P1".into(), "fournil::running".into()],
        }),
        status: None,
        pull_request: Some(PullRequestRecord {
            number: 70,
            url: "https://github.com/acme/shop/pull/70".into(),
            state: PullRequestState::Open,
            ci: CiRecord::Pending,
            auto_merge: true,
        }),
    }
}

fn merged(path: &str, issue: u64) -> TicketRecord {
    let mut record = running(path, issue);
    record.tracked = None;
    record.status = Some(DependencyStatus::Merged);
    record.pull_request.as_mut().unwrap().state = PullRequestState::Merged;
    record
}

#[sqlx::test]
async fn gives_the_web_ui_what_the_scheduler_kept(pool: PgPool) {
    acme(&pool).await;
    let records = [running("acme/shop", 1), merged("acme/shop", 2)];
    record_pass(&pool, &observations(&pool).await, at(5), &records, &[]).await;
    let ui = Observations::new(as_component(&pool, Component::Ui).await);

    let mut kept = ui.all().await.unwrap();

    kept.sort_by_key(|o| o.record.ticket.issue);
    assert_eq!(kept, records.map(|record| Observed { at: at(5), record }));
    assert_eq!(ui.last_pass().await.unwrap(), Some(at(5)));
}

#[sqlx::test]
async fn puts_a_later_record_over_the_earlier_one(pool: PgPool) {
    acme(&pool).await;
    let observations = observations(&pool).await;
    record_pass(&pool, &observations, at(5), &[running("acme/shop", 1)], &[]).await;

    record_pass(&pool, &observations, at(6), &[merged("acme/shop", 1)], &[]).await;

    let kept = observations.all().await.unwrap();
    assert_eq!(
        kept,
        [Observed {
            at: at(6),
            record: merged("acme/shop", 1),
        }]
    );
}

#[sqlx::test]
async fn follows_a_closed_ticket_only_while_the_forge_tracks_it_again(pool: PgPool) {
    acme(&pool).await;
    let observations = observations(&pool).await;
    let records = [
        running("acme/shop", 1),
        merged("acme/shop", 2),
        merged("acme/shop", 3),
    ];
    record_pass(&pool, &observations, at(5), &records, &[]).await;

    let known = observations.known(&[ticket("acme/shop", 3)]).await;

    let mut issues: Vec<_> = known
        .unwrap()
        .into_iter()
        .map(|record| record.ticket.issue.0)
        .collect();
    issues.sort_unstable();
    assert_eq!(issues, [1, 3]);
}

#[sqlx::test]
async fn keeps_nothing_of_a_repository_no_workspace_holds(pool: PgPool) {
    acme(&pool).await;
    let observations = observations(&pool).await;

    record_pass(
        &pool,
        &observations,
        at(5),
        &[running("acme/secret", 1)],
        &[],
    )
    .await;

    assert_eq!(observations.all().await.unwrap(), []);
}

#[sqlx::test]
async fn forgets_the_tickets_of_a_deleted_workspace_at_the_next_pass(pool: PgPool) {
    let acme = acme(&pool).await;
    let observations = observations(&pool).await;
    record_pass(&pool, &observations, at(5), &[running("acme/shop", 1)], &[]).await;
    Workspaces::new(pool.clone())
        .delete(acme, at(6))
        .await
        .unwrap();

    record_pass(&pool, &observations, at(7), &[], &[]).await;

    assert_eq!(observations.all().await.unwrap(), []);
}

#[sqlx::test]
async fn forgets_the_tickets_of_a_detached_repository_at_the_next_pass(pool: PgPool) {
    let acme = acme(&pool).await;
    let observations = observations(&pool).await;
    record_pass(&pool, &observations, at(5), &[running("acme/shop", 1)], &[]).await;
    Repositories::new(pool.clone())
        .detach(acme, &RepoRef::new("github.com", "acme/shop"), at(6))
        .await
        .unwrap();

    record_pass(&pool, &observations, at(7), &[], &[]).await;

    assert_eq!(observations.all().await.unwrap(), []);
}

#[sqlx::test]
async fn removes_a_ticket_gone_from_its_forge(pool: PgPool) {
    acme(&pool).await;
    let observations = observations(&pool).await;
    let records = [running("acme/shop", 1), running("acme/shop", 2)];
    record_pass(&pool, &observations, at(5), &records, &[]).await;

    record_pass(&pool, &observations, at(6), &[], &[ticket("acme/shop", 1)]).await;

    let kept = observations.all().await.unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].record, records[1]);
}

#[sqlx::test]
async fn keeps_a_ticket_whose_texts_hold_a_nul(pool: PgPool) {
    acme(&pool).await;
    let observations = observations(&pool).await;
    let mut odd = running("acme/shop", 1);
    odd.title = "Add\0a cart".into();
    let tracked = odd.tracked.as_mut().unwrap();
    tracked.ready_by = Some("a\0da".into());
    tracked.profiles = vec!["fa\0st".into()];
    tracked.labels = vec!["P\0 1".into()];
    tracked.depends_on = vec![ticket("ac\0me/shop", 7)];

    record_pass(&pool, &observations, at(5), &[odd], &[]).await;

    let kept = observations.all().await.unwrap();
    assert_eq!(kept[0].record.title, "Add\u{FFFD}a cart");
}

#[sqlx::test]
async fn hands_nothing_a_former_holder_left_over_to_the_next_pass(pool: PgPool) {
    let acme = acme(&pool).await;
    let observations = observations(&pool).await;
    record_pass(&pool, &observations, at(5), &[running("acme/shop", 1)], &[]).await;
    Repositories::new(pool.clone())
        .detach(acme, &RepoRef::new("github.com", "acme/shop"), at(6))
        .await
        .unwrap();
    attach(
        &pool,
        acme,
        &RepoRef::new("github.com", "acme/shop"),
        Usage::Managed,
        at(7),
    )
    .await;

    let known = observations.known(&[ticket("acme/shop", 1)]).await.unwrap();

    assert_eq!(known, []);
}

#[sqlx::test]
async fn leaves_out_what_a_puller_taken_for_dead_read(pool: PgPool) {
    acme(&pool).await;
    let observations = observations(&pool).await;
    let dead = Share::new(pool.clone());
    dead.take().await.unwrap();
    dead.leave().await.unwrap();
    record_pass(&pool, &observations, at(6), &[merged("acme/shop", 1)], &[]).await;

    let kept = observations
        .record(&dead, at(5), &[running("acme/shop", 1)], &[])
        .await;

    assert!(!kept.unwrap());
    let record = merged("acme/shop", 1);
    assert_eq!(
        observations.all().await.unwrap(),
        [Observed { at: at(6), record }]
    );
    assert_eq!(observations.last_pass().await.unwrap(), Some(at(6)));
}
