use domain::budget::Usage;
use domain::config::Component;
use domain::event::{Cause, RunStarted};
use domain::outcome::Role;
use domain::ports::runner::{FiledRun, MockRuns, Stopping};
use domain::repository::Usage as Attached;
use domain::run::{Charge, CommitId, Model, RunId};
use domain::ticket::{IssueNumber, TicketId};
use jiff::{SignedDuration, Timestamp};
use mockall::predicate::eq;
use sqlx::PgPool;
use store_postgres::Database;
use store_postgres::artifacts::PgArtifactStore;
use store_postgres::testing::attach;

use super::*;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

fn at(hour: i64) -> Timestamp {
    "2026-12-20T00:00:00Z".parse::<Timestamp>().unwrap() + SignedDuration::from_hours(hour)
}

fn shop() -> RepoRef {
    RepoRef::new("github.com", "acme/shop")
}

fn run(id: &str, workspace: Option<Uuid>, hour: i64) -> Manifest {
    Manifest {
        run: RunId(id.into()),
        ticket: TicketId {
            repo: shop(),
            issue: IssueNumber(1),
        },
        role: Role::Author,
        charge: workspace.map(|workspace| Charge {
            workspace,
            profile: None,
            budget: None,
        }),
        model: Model("m".into()),
        base: CommitId("base".into()),
        mirrors: vec![],
        session: None,
        usage: Usage::default(),
        started_at: at(hour),
        ended_at: None,
        end: None,
        bundle: None,
        reviewed: None,
        broker_projects: Vec::new(),
    }
}

/// Every run of the world.
const ALL: [&str; 3] = ["ours", "legacy", "theirs"];

/// `acme` held `acme/shop` from 0h, ran `ours` and `legacy`, which recorded no workspace, and
/// was deleted at 2h; `beta` attached it at 3h when `held` and ran `theirs` at 4h. Every run left
/// a transcript.
struct World {
    /// The deleted workspace.
    acme: Uuid,
    database: Database,
    /// The database as the scheduler's role, which the purger runs as, reaches it.
    scheduler: Database,
    artifacts: PgArtifactStore,
}

impl World {
    async fn new(pool: &PgPool, held: bool) -> Self {
        let database = Database::from_pool(pool.clone());
        let owner = database
            .accounts()
            .make_super_admin("root@fournil.example", HASH, false)
            .await
            .unwrap()
            .user
            .id;
        let workspaces = database.workspaces();
        let acme = workspaces
            .create("acme", "Acme", owner, &[])
            .await
            .unwrap()
            .id;
        let beta = workspaces
            .create("beta", "Beta", owner, &[])
            .await
            .unwrap()
            .id;
        attach(pool, acme, &shop(), Attached::Managed, at(0)).await;
        workspaces.delete(acme, at(2)).await.unwrap();
        if held {
            attach(pool, beta, &shop(), Attached::Managed, at(3)).await;
        }
        let scheduler = store_postgres::testing::as_component(pool, Component::Scheduler).await;
        let artifacts = PgArtifactStore::new(scheduler.clone());
        for manifest in [
            run("ours", Some(acme), 1),
            run("legacy", None, 1),
            run("theirs", Some(beta), 4),
        ] {
            artifacts.save_manifest(&manifest).await.unwrap();
        }
        for id in ALL {
            artifacts
                .append_state(&RunId(id.into()), "transcript.jsonl".as_ref(), 0, b"{}")
                .await
                .unwrap();
        }
        Self {
            acme,
            database,
            scheduler: Database::from_pool(scheduler),
            artifacts,
        }
    }

    fn purger(
        &self,
        runner: MockRuns,
        copies: MockCopies,
    ) -> Purger<MockRuns, PgArtifactStore, MockCopies> {
        Purger::new(
            self.scheduler.purges(),
            runner,
            self.artifacts.clone(),
            copies,
        )
    }

    /// The runs whose transcript is still there.
    async fn kept(&self) -> Vec<&'static str> {
        let mut kept = Vec::new();
        for id in ALL {
            let files = self.artifacts.state_files(&RunId(id.into())).await.unwrap();
            if !files.is_empty() {
                kept.push(id);
            }
        }
        kept
    }
}

fn idle() -> MockRuns {
    let mut runner = MockRuns::new();
    runner
        .expect_list()
        .returning(|| Box::pin(async { Ok(vec![]) }));
    runner
}

fn copies(forgotten: usize) -> MockCopies {
    let mut copies = MockCopies::new();
    copies
        .expect_forget()
        .times(forgotten)
        .returning(|_, _| Box::pin(async { Ok(()) }));
    copies
}

/// A run of `workspace` whose engine has not started.
fn starting(id: &str, workspace: Uuid) -> FiledRun {
    let ticket = run(id, None, 1).ticket;
    FiledRun {
        run: RunId(id.into()),
        workspace,
        announcement: Some((
            RunStarted {
                ticket: (&ticket).into(),
                workspace_id: Some(workspace),
                run_id: id.into(),
                role: "author".into(),
                model: "m".into(),
                base: "base".into(),
                resumed_session: None,
                profile: None,
                budget_id: None,
                title: None,
            },
            Cause::start(),
        )),
        ticket,
        filed_at: Timestamp::UNIX_EPOCH,
        started_at: None,
        announced: false,
        stopping: None,
        ended: false,
        failure: None,
    }
}

fn asked(runs: Vec<FiledRun>) -> MockRuns {
    let mut asked = MockRuns::new();
    asked.expect_list().returning(move || {
        let runs = runs.clone();
        Box::pin(async move { Ok(runs) })
    });
    asked
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn cancels_the_runs_the_deleted_workspace_has_going_even_before_they_start(pool: PgPool) {
    let world = World::new(&pool, true).await;
    let mut runs = asked(vec![
        starting("new", world.acme),
        starting("theirs", Uuid::nil()),
    ]);
    runs.expect_cancel()
        .with(eq(RunId("new".into())))
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));

    world.purger(runs, copies(0)).purge(at(5)).await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_nothing_while_a_run_of_another_repository_may_copy_the_mirror(pool: PgPool) {
    let world = World::new(&pool, true).await;
    let mut going = starting("ours", world.acme);
    going.ticket.repo = RepoRef::new("github.com", "acme/billing");
    going.stopping = Some(Stopping::Cancelled);

    world
        .purger(asked(vec![going]), copies(0))
        .purge(at(5))
        .await;

    assert_eq!(world.kept().await, ALL);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_nothing_while_a_run_of_the_deleted_workspace_goes(pool: PgPool) {
    let world = World::new(&pool, true).await;
    let mut going = starting("ours", world.acme);
    going.stopping = Some(Stopping::Cancelled);

    world
        .purger(asked(vec![going]), copies(0))
        .purge(at(5))
        .await;

    assert_eq!(world.kept().await, ALL);
    assert_eq!(world.database.purges().pending().await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_the_deleted_workspaces_ticket_runs_and_keeps_what_another_made_since(pool: PgPool) {
    let world = World::new(&pool, true).await;

    world.purger(idle(), copies(1)).purge(at(5)).await;

    let kept = world.kept().await;
    assert!(
        !kept.contains(&"ours") && !kept.contains(&"legacy"),
        "{kept:?}"
    );
    assert!(kept.contains(&"theirs"), "{kept:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_only_the_deleted_workspace_s_mirror_and_clone(pool: PgPool) {
    let world = World::new(&pool, true).await;
    let acme = world.database.purges().pending().await.unwrap()[0].workspace_id;
    let mut copies = MockCopies::new();
    copies
        .expect_forget()
        .withf(move |workspace, repo| *workspace == acme && *repo == shop())
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(()) }));

    world.purger(idle(), copies).purge(at(5)).await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn takes_a_purge_once(pool: PgPool) {
    let world = World::new(&pool, false).await;
    world.purger(idle(), copies(1)).purge(at(5)).await;
    let mut untouched = MockRuns::new();
    untouched.expect_list().never();

    world.purger(untouched, copies(0)).purge(at(6)).await;

    assert_eq!(world.database.purges().pending().await.unwrap(), []);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_again_what_an_interrupted_purge_left_without_failing(pool: PgPool) {
    let world = World::new(&pool, false).await;
    world.artifacts.erase(&RunId("ours".into())).await.unwrap();

    world.purger(idle(), copies(1)).purge(at(5)).await;

    assert_eq!(world.database.purges().pending().await.unwrap(), []);
    assert_eq!(world.kept().await, ["theirs"]);
}
