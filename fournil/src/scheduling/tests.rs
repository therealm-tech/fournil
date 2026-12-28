use std::time::Duration;

use domain::event::Cause;
use domain::ports::runner::Runs as _;
use domain::repository::Usage;
use sqlx::PgPool;
use store_postgres::testing::{announcement, attach, keep_pass, run_spec};
use tokio::task::{JoinHandle, LocalSet};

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
