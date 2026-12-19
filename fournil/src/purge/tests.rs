use artifact_store_local::LocalArtifactStore;
use domain::budget::Usage;
use domain::outcome::Role;
use domain::ports::runner::MockRunner;
use domain::run::{Charge, CommitId, Model, RunId};
use domain::ticket::{IssueNumber, TicketId};
use jiff::{SignedDuration, Timestamp};
use mockall::predicate::eq;
use sqlx::PgPool;
use store_postgres::Database;
use uuid::Uuid;

use super::*;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

fn at(hour: i64) -> Timestamp {
    "2026-12-20T00:00:00Z".parse::<Timestamp>().unwrap() + SignedDuration::from_hours(hour)
}

fn shop() -> RepoRef {
    RepoRef::new("github", "acme/shop")
}

fn run(id: &str, workspace: Option<Uuid>, hour: i64) -> Manifest {
    Manifest {
        run: RunId(id.into()),
        ticket: TicketId {
            repo: shop(),
            issue: IssueNumber(1),
        },
        role: Role::Author,
        milestone: None,
        charge: workspace.map(|workspace| Charge {
            workspace,
            profile: None,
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
    }
}

/// `acme` held `acme/shop` from 0h, ran `ours` and `legacy` on it, and was deleted at 2h;
/// `beta` attached it at 3h when `held` and ran `theirs` at 4h.
struct World {
    database: Database,
    artifacts: LocalArtifactStore,
    _dir: tempfile::TempDir,
}

impl World {
    async fn new(pool: &PgPool, held: bool) -> Self {
        let database = Database::migrate(pool.clone()).await.unwrap();
        let owner = database
            .accounts()
            .make_super_admin("root@fournil.example", HASH, false)
            .await
            .unwrap()
            .user
            .id;
        let workspaces = database.workspaces();
        let acme = workspaces.create("acme", "Acme", owner).await.unwrap().id;
        let beta = workspaces.create("beta", "Beta", owner).await.unwrap().id;
        workspaces
            .attach(acme, "github", "acme/shop", at(0))
            .await
            .unwrap();
        workspaces.delete(acme, at(2)).await.unwrap();
        if held {
            workspaces
                .attach(beta, "github", "acme/shop", at(3))
                .await
                .unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let artifacts = LocalArtifactStore::new(dir.path()).unwrap();
        for manifest in [
            run("ours", Some(acme), 1),
            run("legacy", None, 1),
            run("theirs", Some(beta), 4),
        ] {
            artifacts.save_manifest(&manifest).await.unwrap();
        }
        Self {
            database,
            artifacts,
            _dir: dir,
        }
    }

    fn purger(
        &self,
        runner: MockRunner,
        copies: MockCopies,
    ) -> Purger<MockRunner, LocalArtifactStore, MockCopies> {
        Purger::new(
            self.database.purges(),
            self.database.workspaces(),
            runner,
            self.artifacts.clone(),
            copies,
        )
    }

    async fn kept(&self) -> Vec<String> {
        let mut kept = Vec::new();
        for id in ["ours", "legacy", "theirs"] {
            if self
                .artifacts
                .manifest(&RunId(id.into()))
                .await
                .unwrap()
                .is_some()
            {
                kept.push(id.to_owned());
            }
        }
        kept
    }
}

fn idle() -> MockRunner {
    let mut runner = MockRunner::new();
    runner
        .expect_list_active()
        .returning(|| Box::pin(async { Ok(vec![]) }));
    runner
}

fn copies(forgotten: usize) -> MockCopies {
    let mut copies = MockCopies::new();
    copies
        .expect_forget()
        .times(forgotten)
        .returning(|_| Box::pin(async { Ok(()) }));
    copies
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn cancels_the_runs_the_deleted_workspace_has_going(pool: PgPool) {
    let world = World::new(&pool, true).await;
    let mut runner = MockRunner::new();
    runner
        .expect_list_active()
        .returning(|| Box::pin(async { Ok(vec![RunId("ours".into()), RunId("theirs".into())]) }));
    runner
        .expect_cancel()
        .with(eq(RunId("ours".into())))
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));

    world.purger(runner, copies(0)).purge(at(5)).await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_the_deleted_workspaces_runs_and_keeps_what_another_made_since(pool: PgPool) {
    let world = World::new(&pool, true).await;

    world.purger(idle(), copies(0)).purge(at(5)).await;

    assert_eq!(world.kept().await, ["theirs"]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_the_mirror_and_clone_of_a_repository_no_workspace_holds(pool: PgPool) {
    let world = World::new(&pool, false).await;
    let mut copies = MockCopies::new();
    copies
        .expect_forget()
        .with(eq(shop()))
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));

    world.purger(idle(), copies).purge(at(5)).await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn takes_a_purge_once(pool: PgPool) {
    let world = World::new(&pool, false).await;
    world.purger(idle(), copies(1)).purge(at(5)).await;
    let mut untouched = MockRunner::new();
    untouched.expect_list_active().never();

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
