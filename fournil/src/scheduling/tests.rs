use std::time::Duration;

use domain::budget::{Tokens, Usage as Spent};
use domain::event::Cause;
use domain::ports::artifacts::ArtifactStore as _;
use domain::ports::runner::Runs as _;
use domain::repository::Usage;
use domain::run::{Manifest, RunId, Usd};
use sqlx::PgPool;
use store_postgres::leases::{Begun, NewLease};
use store_postgres::providers::ProviderKind;
use store_postgres::runs::PATIENCE;
use store_postgres::testing::{announcement, attach, follow, keep_pass, run_spec};
use tokio::task::{JoinHandle, LocalSet};
use uuid::Uuid;

use super::*;
use crate::testing;

type Running = JoinHandle<Result<(), String>>;

/// `fournil scheduler` on the database of `pool`, until its token is cancelled.
fn started(pool: &PgPool) -> (CancellationToken, Running) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = testing::parse(&testing::minimal_config(dir.path(), "unused"));
    config.database = testing::database_of(pool);
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    let running = tokio::task::spawn_local(async move {
        let stopped = scheduler(&config, stop).await;
        stopped.map_err(|error| format!("{error:?}"))
    });
    (shutdown, running)
}

async fn until_locked(pool: &PgPool) {
    let held = "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted \
                AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";
    tokio::time::timeout(Duration::from_secs(20), async {
        while sqlx::query_scalar::<_, i64>(held)
            .fetch_one(pool)
            .await
            .unwrap()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("no scheduler took the lock");
}

/// Files a run no scheduler of this process asked for, which the one that ticks ends.
async fn ended_by_a_scheduler(pool: &PgPool) -> bool {
    let key = OpeningKey::generate();
    let runs = Database::from_pool(pool.clone())
        .runs()
        .sealed_to(key.sealing_key().clone());
    let spec = run_spec("r1", 7);
    runs.start(&spec, &announcement(&spec), &Cause::start())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(40), async {
        while runs.list().await.unwrap().iter().any(|run| !run.ended) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .is_ok()
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn a_second_scheduler_takes_over_once_the_first_stops(pool: PgPool) {
    LocalSet::new()
        .run_until(async {
            let (first, stopped) = started(&pool);
            until_locked(&pool).await;
            let (_second, waiting) = started(&pool);
            tokio::time::sleep(Duration::from_secs(3)).await;
            assert!(!waiting.is_finished(), "the second did not wait");

            first.cancel();
            assert_eq!(stopped.await.unwrap(), Ok(()));

            assert!(
                ended_by_a_scheduler(&pool).await,
                "the second never took over"
            );
            assert!(!waiting.is_finished());
        })
        .await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn a_scheduler_stops_while_it_waits_for_its_turn(pool: PgPool) {
    LocalSet::new()
        .run_until(async {
            let _other = testing::locked(&pool).await;
            let (shutdown, waiting) = started(&pool);
            tokio::time::sleep(Duration::from_secs(2)).await;

            shutdown.cancel();

            assert_eq!(waiting.await.unwrap(), Ok(()));
        })
        .await;
}

/// Whether `turn` gives the scheduler a pass that started at `at`.
async fn counts(pool: &PgPool, turn: &mut Turn, at: jiff::Timestamp) -> bool {
    let acme = testing::workspace(pool, "acme").await.id;
    let shop = domain::repo::RepoRef::new("github.com", "acme/shop");
    attach(pool, acme, &shop, Usage::Managed, at).await;
    let mut pass = Snapshot::empty(at);
    pass.unreachable.push(shop);
    let snapshots = Database::from_pool(pool.clone()).snapshots();
    keep_pass(pool, &snapshots, &pass).await;
    let given = turn.feed.next().await.unwrap();
    given.iter().any(|pass| !pass.unreachable.is_empty())
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn acts_on_the_first_pass_of_a_puller_started_after_its_turn(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let mut turn = Turn::now(&database).await.unwrap().unwrap();
    let first = database.snapshots().now().await.unwrap();

    let counted = counts(&pool, &mut turn, first).await;

    assert!(counted, "the first pass was left out");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_out_a_pass_started_as_the_instance_before_stopped(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let before = testing::locked(&pool).await;
    let shutdown = CancellationToken::new();
    let stopping = async {
        before.release().await;
        database.snapshots().now().await.unwrap()
    };
    let (turn, stopped) = tokio::join!(Turn::next(&database, &shutdown), stopping);

    let counted = counts(&pool, &mut turn.unwrap(), stopped).await;

    assert!(!counted, "the pass may show a ticket before its last move");
}

/// Leaves `r1` as a fournil that died would: its lease open, `used` counted there alone, and its
/// runner silent for too long.
async fn left_behind(database: &Database, pool: &PgPool, used: Spent) {
    let spec = run_spec("r1", 7);
    let manifest = Manifest {
        run: spec.run.clone(),
        ticket: spec.ticket,
        role: spec.role,
        charge: Some(spec.charge),
        model: spec.model.id,
        base: spec.workspace.target.base,
        reviewed: None,
        broker_projects: vec![],
        mirrors: vec![],
        session: None,
        usage: Spent::default(),
        started_at: jiff::Timestamp::now(),
        ended_at: None,
        end: None,
        bundle: None,
    };
    database.artifacts().save_manifest(&manifest).await.unwrap();
    let (leases, token, call) = (database.leases(), [1; 32], Uuid::now_v7());
    let lease = NewLease {
        run: "r1",
        token: &token,
        kind: ProviderKind::OpenaiCompatible,
        base_url: Some("https://llm.example/v1"),
        model: "qwen",
        prices: Some("{}"),
        credential: None,
        budget: None,
        day: None,
    };
    leases.open(lease).await.unwrap();
    follow(pool, "r1", Duration::ZERO).await;
    let begun = leases.begin_call(&token, call, Uuid::nil(), PATIENCE, 8);
    assert!(matches!(begun.await, Ok(Begun::Yes(_))));
    leases.end_call("r1", call, used, false).await.unwrap();
    follow(pool, "r1", PATIENCE * 2).await;
}

/// What the manifest of `r1` says it used, once its lease is gone.
async fn recorded(database: &Database, pool: &PgPool) -> Spent {
    let left = "SELECT count(*) FROM gateway_leases";
    tokio::time::timeout(Duration::from_secs(40), async {
        while sqlx::query_scalar::<_, i64>(left)
            .fetch_one(pool)
            .await
            .unwrap()
            > 0
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the lease is still there");
    let run = RunId("r1".into());
    let manifest = database.artifacts().manifest(&run).await.unwrap();
    manifest.unwrap().usage
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn a_scheduler_that_starts_records_what_an_expired_lease_used(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let used = Spent {
        tokens: Tokens(1500),
        cost: Some(Usd(0.25)),
    };
    left_behind(&database, &pool, used).await;

    let usage = LocalSet::new()
        .run_until(async {
            let _started = started(&pool);
            recorded(&database, &pool).await
        })
        .await;

    assert_eq!(usage, used);
}
