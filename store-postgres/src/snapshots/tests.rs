use domain::config::Component;
use domain::observation::TicketObservation;
use domain::repository::Usage;
use domain::ticket::{Access, Account, Issue, IssueNumber, TicketId, TicketState};

use uuid::Uuid;

use super::*;
use crate::accounts::Accounts;
use crate::testing::{as_component, attach, keep_pass};
use crate::workspaces::Workspaces;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

fn at(minute: i64) -> Timestamp {
    "2026-12-20T00:00:00Z".parse::<Timestamp>().unwrap() + jiff::SignedDuration::from_mins(minute)
}

fn shop() -> RepoRef {
    RepoRef::new("github.com", "acme/shop")
}

fn billing() -> RepoRef {
    RepoRef::new("github.com", "acme/billing")
}

/// A workspace that holds `acme/shop` and `acme/billing`.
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
    for repo in [shop(), billing()] {
        attach(pool, acme, &repo, Usage::Managed, at(0)).await;
    }
    acme
}

/// The snapshots, as the scheduler's role reaches them.
async fn snapshots(pool: &PgPool) -> Snapshots {
    Snapshots::new(as_component(pool, Component::Scheduler).await)
}

fn read(repo: RepoRef, body: &str) -> RepositoryObservation {
    let ticket = TicketId {
        repo: repo.clone(),
        issue: IssueNumber(1),
    };
    RepositoryObservation {
        unreadable: vec![TicketId {
            repo: repo.clone(),
            issue: IssueNumber(2),
        }],
        repo,
        tickets: vec![TicketObservation {
            issue: Issue {
                ticket,
                title: "Add a cart".into(),
                body: body.into(),
                author: Account {
                    login: "ada".into(),
                    access: Access::Write,
                },
                state: TicketState::Queued,
                ready_by: None,
                ready_at: Some(at(1)),
                state_since: Some(at(2)),
                depends_on: vec![],
                unresolved_depends_on: vec![],
                edited: None,
                profile_labels: vec![],
                labels: vec![],
            },
            dependencies: vec![],
            comments: vec![],
            pull_request: None,
        }],
    }
}

fn taken(minute: i64, repositories: Vec<RepositoryObservation>) -> Snapshot {
    Snapshot {
        repositories,
        ..Snapshot::empty(at(minute))
    }
}

/// `pass`, had it read `repositories` alone.
fn taken_as(pass: &Snapshot, repositories: Vec<RepositoryObservation>) -> Snapshot {
    Snapshot {
        repositories,
        ..pass.clone()
    }
}

#[sqlx::test]
async fn gives_back_the_pass_it_kept(pool: PgPool) {
    acme(&pool).await;
    let snapshots = snapshots(&pool).await;
    let mut pass = taken(5, vec![read(shop(), "In euros.")]);
    pass.unreachable = vec![billing()];
    keep_pass(&pool, &snapshots, &pass).await;

    let kept = snapshots.after(at(4), &BTreeMap::new()).await.unwrap();

    assert_eq!(kept, [pass]);
}

#[sqlx::test]
async fn gives_no_pass_that_started_at_the_given_time_or_before(pool: PgPool) {
    acme(&pool).await;
    let snapshots = snapshots(&pool).await;
    let pass = taken(5, vec![read(shop(), "")]);
    keep_pass(&pool, &snapshots, &pass).await;

    let kept = snapshots.after(at(5), &BTreeMap::new()).await.unwrap();

    assert_eq!(kept, []);
}

#[sqlx::test]
async fn keeps_the_last_pass_over_each_repository_alone(pool: PgPool) {
    acme(&pool).await;
    let snapshots = snapshots(&pool).await;
    let first = taken(5, vec![read(shop(), ""), read(billing(), "")]);
    let second = taken(6, vec![read(billing(), ""), read(shop(), "In euros.")]);
    keep_pass(&pool, &snapshots, &first).await;
    keep_pass(&pool, &snapshots, &second).await;

    let kept = snapshots.after(at(0), &BTreeMap::new()).await.unwrap();

    assert_eq!(kept, [second]);
}

#[sqlx::test]
async fn gives_a_repository_again_only_past_the_date_it_was_seen_at(pool: PgPool) {
    acme(&pool).await;
    let snapshots = snapshots(&pool).await;
    let pass = taken(5, vec![read(shop(), ""), read(billing(), "")]);
    keep_pass(&pool, &snapshots, &pass).await;
    let seen = BTreeMap::from([(shop(), at(5))]);

    let kept = snapshots.after(at(0), &seen).await.unwrap();

    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].repositories, [read(billing(), "")]);
}

#[sqlx::test]
async fn leaves_out_a_repository_no_workspace_holds(pool: PgPool) {
    acme(&pool).await;
    let snapshots = snapshots(&pool).await;
    let other = RepoRef::new("github.com", "acme/secret");
    let pass = taken(5, vec![read(other, "In euros."), read(shop(), "")]);
    keep_pass(&pool, &snapshots, &pass).await;

    let kept = snapshots.after(at(0), &BTreeMap::new()).await.unwrap();

    assert_eq!(kept, [taken_as(&pass, vec![read(shop(), "")])]);
}

#[sqlx::test]
async fn leaves_out_a_repository_only_read_as_context(pool: PgPool) {
    let acme = acme(&pool).await;
    let docs = RepoRef::new("github.com", "acme/docs");
    attach(&pool, acme, &docs, Usage::Context, at(0)).await;
    let snapshots = snapshots(&pool).await;
    let pass = taken(5, vec![read(docs, "In euros.")]);
    keep_pass(&pool, &snapshots, &pass).await;

    let kept = snapshots.after(at(0), &BTreeMap::new()).await.unwrap();

    assert_eq!(kept, []);
}

#[sqlx::test]
async fn keeps_the_other_repositories_when_one_is_too_large(pool: PgPool) {
    acme(&pool).await;
    let mut snapshots = snapshots(&pool).await;
    snapshots.max_document = 10_000;
    let flooded = read(shop(), &"a".repeat(10_000));
    let pass = taken(5, vec![flooded, read(billing(), "")]);
    keep_pass(&pool, &snapshots, &pass).await;

    let kept = snapshots.after(at(0), &BTreeMap::new()).await.unwrap();

    assert_eq!(kept[0].unreachable, [shop()]);
    assert_eq!(kept[0].repositories, [read(billing(), "")]);
}

#[sqlx::test]
async fn keeps_the_other_repositories_when_the_database_refuses_one(pool: PgPool) {
    acme(&pool).await;
    sqlx::query(
        "ALTER TABLE repository_snapshots ADD CONSTRAINT refused \
         CHECK (observation::text NOT LIKE '%too much%')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let snapshots = snapshots(&pool).await;
    let pass = taken(5, vec![read(shop(), "too much"), read(billing(), "")]);
    keep_pass(&pool, &snapshots, &pass).await;

    let kept = snapshots.after(at(0), &BTreeMap::new()).await.unwrap();

    assert_eq!(kept[0].unreachable, [shop()]);
    assert_eq!(kept[0].repositories, [read(billing(), "")]);
}

#[sqlx::test]
async fn keeps_a_pass_whose_issue_holds_a_nul(pool: PgPool) {
    acme(&pool).await;
    let snapshots = snapshots(&pool).await;
    let pass = taken(5, vec![read(shop(), "a\0b")]);

    keep_pass(&pool, &snapshots, &pass).await;

    let kept = snapshots.after(at(0), &BTreeMap::new()).await.unwrap();

    assert_eq!(kept[0].repositories, [read(shop(), "a\u{FFFD}b")]);
}

#[sqlx::test]
async fn takes_a_repository_it_cannot_read_back_as_unreachable(pool: PgPool) {
    acme(&pool).await;
    let snapshots = snapshots(&pool).await;
    let pass = taken(5, vec![read(shop(), ""), read(billing(), "")]);
    keep_pass(&pool, &snapshots, &pass).await;
    sqlx::query("UPDATE repository_snapshots SET observation = '{}' WHERE repository_path = $1")
        .bind(shop().path)
        .execute(&pool)
        .await
        .unwrap();

    let kept = snapshots.after(at(0), &BTreeMap::new()).await.unwrap();

    assert_eq!(kept[0].unreachable, [shop()]);
    assert_eq!(kept[0].repositories, [read(billing(), "")]);
}

#[sqlx::test]
async fn hides_the_issues_from_the_web_ui(pool: PgPool) {
    let ui = Snapshots::new(as_component(&pool, Component::Ui).await);

    let read = ui.after(at(0), &BTreeMap::new()).await;

    assert!(read.is_err(), "{read:?}");
}

#[sqlx::test]
async fn wakes_who_listens_once_a_pass_is_kept(pool: PgPool) {
    acme(&pool).await;
    let snapshots = snapshots(&pool).await;
    let mut wakeups = snapshots.wakeups().await.unwrap();
    keep_pass(&pool, &snapshots, &taken(5, vec![])).await;

    let woken = wakeups.wait().await;

    assert!(woken);
}
