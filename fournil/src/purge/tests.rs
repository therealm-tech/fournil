use artifact_store_local::LocalArtifactStore;
use domain::budget::Usage;
use domain::config::Component;
use domain::event::{Cause, NewEvent, Repository, RunEnded, Source};
use domain::outcome::Role;
use domain::ports::event_log::EventLog;
use domain::ports::runner::MockRunner;
use domain::run::{Charge, CommitId, Model, ReleaseManifest, RunId};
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

/// Every run of the world, ticket and release runs alike.
const ALL: [&str; 7] = [
    "ours",
    "legacy",
    "theirs",
    "ours-release",
    "theirs-release",
    "past-release",
    "later-past-release",
];

fn release(id: &str, workspace: Uuid, hour: i64) -> ReleaseManifest {
    ReleaseManifest {
        run: RunId(id.into()),
        repo: shop(),
        version: "1.2.0".parse().unwrap(),
        workspace,
        started_at: at(hour),
    }
}

fn past(id: &str, hour: i64) -> PastRelease {
    PastRelease {
        run: RunId(id.into()),
        repo: shop(),
        started_at: at(hour),
    }
}

/// `acme` held `acme/shop` from 0h, ran `ours`, `legacy`, `ours-release` and `past-release` on
/// it, and was deleted at 2h; `beta` attached it at 3h when `held` and ran `theirs` and
/// `theirs-release` at 4h. `past-release` and `later-past-release`, from 4h, recorded no
/// workspace: the event log alone tells them. Every run left a transcript.
struct World {
    database: Database,
    /// The database as the scheduler's role, which the purger runs as, reaches it.
    scheduler: Database,
    artifacts: LocalArtifactStore,
    _dir: tempfile::TempDir,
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
        for manifest in [
            release("ours-release", acme, 1),
            release("theirs-release", beta, 4),
        ] {
            artifacts.save_release_manifest(&manifest).await.unwrap();
        }
        for id in ALL {
            let state = artifacts.engine_state_dir(&RunId(id.into())).await.unwrap();
            std::fs::write(state.join("transcript.jsonl"), "{}").unwrap();
        }
        let scheduler = store_postgres::testing::as_component(pool, Component::Scheduler).await;
        Self {
            database,
            scheduler: Database::from_pool(scheduler),
            artifacts,
            _dir: dir,
        }
    }

    fn purger(
        &self,
        runner: MockRunner,
        copies: MockCopies,
    ) -> Purger<MockRunner, LocalArtifactStore, MockCopies, MockReleaseHistory> {
        let mut history = MockReleaseHistory::new();
        history.expect_releases().returning(|| {
            Ok(vec![
                past("ours-release", 1),
                past("past-release", 1),
                past("theirs-release", 4),
                past("later-past-release", 4),
            ])
        });
        Purger::new(
            self.scheduler.purges(),
            self.scheduler.workspaces(),
            runner,
            self.artifacts.clone(),
            copies,
            history,
        )
    }

    /// The runs whose transcript is still there.
    fn kept(&self) -> Vec<&'static str> {
        ALL.into_iter()
            .filter(|id| {
                let state = self.artifacts.engine_state_path(&RunId((*id).into()));
                state.unwrap().join("transcript.jsonl").exists()
            })
            .collect()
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
async fn cancels_a_release_run_the_deleted_workspace_has_going(pool: PgPool) {
    let world = World::new(&pool, true).await;
    let mut runner = MockRunner::new();
    runner.expect_list_active().returning(|| {
        Box::pin(async {
            Ok(vec![
                RunId("ours-release".into()),
                RunId("theirs-release".into()),
            ])
        })
    });
    runner
        .expect_cancel()
        .with(eq(RunId("ours-release".into())))
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));

    world.purger(runner, copies(0)).purge(at(5)).await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_the_deleted_workspaces_ticket_runs_and_keeps_what_another_made_since(pool: PgPool) {
    let world = World::new(&pool, true).await;

    world.purger(idle(), copies(0)).purge(at(5)).await;

    let kept = world.kept();
    assert!(
        !kept.contains(&"ours") && !kept.contains(&"legacy"),
        "{kept:?}"
    );
    assert!(kept.contains(&"theirs"), "{kept:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_a_release_run_of_the_deleted_workspace_with_its_transcript(pool: PgPool) {
    let world = World::new(&pool, true).await;

    world.purger(idle(), copies(0)).purge(at(5)).await;

    assert!(!world.kept().contains(&"ours-release"));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_a_release_run_another_workspace_made_later_on_the_repository(pool: PgPool) {
    let world = World::new(&pool, true).await;

    world.purger(idle(), copies(0)).purge(at(5)).await;

    assert!(world.kept().contains(&"theirs-release"));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_a_release_run_that_recorded_no_workspace_only_when_it_ran_during_the_stay(
    pool: PgPool,
) {
    let world = World::new(&pool, true).await;

    world.purger(idle(), copies(0)).purge(at(5)).await;

    let kept = world.kept();
    assert!(!kept.contains(&"past-release"), "{kept:?}");
    assert!(kept.contains(&"later-past-release"), "{kept:?}");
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
    assert_eq!(
        world.kept(),
        ["theirs", "theirs-release", "later-past-release"]
    );
}

#[tokio::test]
async fn reads_the_release_runs_of_the_event_log_and_leaves_the_ticket_runs_out() {
    let dir = tempfile::tempdir().unwrap();
    let log = event_log_jsonl::JsonlEventLog::in_state_dir(dir.path())
        .await
        .unwrap();
    for issue in [None, Some(7)] {
        let ended = RunEnded {
            repository: Repository::from(&shop()),
            issue,
            workspace_id: None,
            run_id: format!("r-{issue:?}"),
            role: "releaser".into(),
            milestone: Some("1.2.0".into()),
            end: "finished".into(),
            outcome: None,
            cost_usd: None,
            tokens: 0,
            cost_complete: true,
            started_at: at(1),
            ended_at: Some(at(2)),
        };
        let event = NewEvent::new(Source::Publisher, at(2), &Cause::start(), ended);
        log.append(&event).await.unwrap();
    }
    let history = EventLogReleases {
        path: dir.path().join(event_log_jsonl::JsonlEventLog::FILE_NAME),
    };

    let releases = history.releases();

    assert_eq!(releases.unwrap(), [past("r-None", 1)]);
}
