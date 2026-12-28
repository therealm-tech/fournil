use domain::config::Component;
use domain::event::Cause;
use domain::ports::runner::{FiledRun, MockRunner, Runs as _};
use sqlx::PgPool;
use store_postgres::runs::SealedRuns;
use store_postgres::testing::{announcement, as_component, run_spec};

use super::*;

/// The runs as the scheduler's role reaches them, one asked for already.
async fn one_asked(pool: &PgPool) -> (Runs, SealedRuns, OpeningKey) {
    let key = OpeningKey::generate();
    let runs = Runs::new(as_component(pool, Component::Scheduler).await);
    let asked = runs.sealed_to(key.sealing_key().clone());
    let spec = run_spec("r1", 7);
    asked
        .start(&spec, &announcement(&spec), &Cause::start())
        .await
        .unwrap();
    (runs, asked, key)
}

/// Completes with the run once `stands` holds for it, or fails after ten seconds.
async fn once(asked: &SealedRuns, stands: impl Fn(&FiledRun) -> bool) -> FiledRun {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let run = asked.list().await.unwrap().remove(0);
            if stands(&run) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run never stood so")
}

/// Serves `runner` until `done`, and gives what `done` does.
async fn serve_until<T>(
    runs: &Runs,
    key: &OpeningKey,
    runner: MockRunner,
    done: impl Future<Output = T>,
) -> T {
    let shutdown = CancellationToken::new();
    let stop = async {
        let done = done.await;
        shutdown.cancel();
        done
    };
    let (served, done) = tokio::join!(serve(runs, key, runner, &shutdown), stop);
    served.unwrap();
    done
}

/// A runner whose run goes until it is cancelled, or fournil stops.
fn going() -> MockRunner {
    let stopped = CancellationToken::new();
    let mut runner = MockRunner::new();
    runner
        .expect_start()
        .returning(|_| Box::pin(async { Ok(()) }));
    let ended = stopped.clone();
    runner.expect_ended().returning(move |_| {
        let ended = ended.clone();
        Box::pin(async move { ended.cancelled().await })
    });
    let cancelled = stopped.clone();
    runner.expect_cancel().returning(move |_| {
        cancelled.cancel();
        Box::pin(async { Ok(()) })
    });
    runner.expect_shutdown().returning(move || {
        stopped.cancel();
        Box::pin(async {})
    });
    runner
}

fn failing(start: fn() -> domain::ports::PortResult<()>) -> MockRunner {
    let mut runner = MockRunner::new();
    runner
        .expect_start()
        .returning(move |_| Box::pin(async move { start() }));
    runner.expect_shutdown().returning(|| Box::pin(async {}));
    runner
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn starts_the_run_asked_for_and_says_it_goes(pool: PgPool) {
    let (runs, asked, key) = one_asked(&pool).await;

    let run = serve_until(
        &runs,
        &key,
        going(),
        once(&asked, |run| run.started_at.is_some()),
    )
    .await;

    assert!(!run.ended, "{run:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_a_run_no_longer_wanted_and_says_it_ended(pool: PgPool) {
    let (runs, asked, key) = one_asked(&pool).await;

    let run = serve_until(&runs, &key, going(), async {
        let run = once(&asked, |run| run.started_at.is_some()).await.run;
        asked.cancel(&run).await.unwrap();
        once(&asked, |run| run.ended).await
    })
    .await;

    assert_eq!(run.failure, None);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_a_run_cancelled_while_it_starts(pool: PgPool) {
    let (runs, asked, key) = one_asked(&pool).await;
    let stopped = CancellationToken::new();
    let starting = Arc::new(tokio::sync::Notify::new());
    let mut runner = MockRunner::new();
    let (stop, begun) = (stopped.clone(), Arc::clone(&starting));
    runner.expect_start().returning(move |_| {
        begun.notify_one();
        let stop = stop.clone();
        Box::pin(async move {
            stop.cancelled().await;
            Err(domain::ports::PortError::Other("cancelled".into()))
        })
    });
    runner.expect_cancel().returning(move |_| {
        stopped.cancel();
        Box::pin(async { Ok(()) })
    });
    runner.expect_shutdown().returning(|| Box::pin(async {}));

    let run = serve_until(&runs, &key, runner, async {
        starting.notified().await;
        asked.cancel(&RunId("r1".into())).await.unwrap();
        once(&asked, |run| run.ended).await
    })
    .await;

    assert_eq!(run.failure.as_deref(), Some("cancelled"));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn says_why_a_run_did_not_start(pool: PgPool) {
    let (runs, asked, key) = one_asked(&pool).await;
    let runner = failing(|| {
        Err(domain::ports::PortError::Transient(
            "the remote hung up".into(),
        ))
    });

    let run = serve_until(&runs, &key, runner, once(&asked, |run| run.ended)).await;

    let failure = run.failure.unwrap();
    assert!(failure.contains("the remote hung up"), "{failure}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn ends_a_run_whose_start_panics(pool: PgPool) {
    let (runs, asked, key) = one_asked(&pool).await;

    let run = serve_until(
        &runs,
        &key,
        failing(|| panic!("a bug")),
        once(&asked, |run| run.ended),
    )
    .await;

    assert!(run.failure.is_some(), "{run:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_the_runs_still_going_when_fournil_stops(pool: PgPool) {
    let (runs, asked, key) = one_asked(&pool).await;

    serve_until(
        &runs,
        &key,
        going(),
        once(&asked, |run| run.started_at.is_some()),
    )
    .await;

    assert!(asked.list().await.unwrap()[0].ended);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn ends_a_run_claimed_and_never_followed(pool: PgPool) {
    let (runs, asked, key) = one_asked(&pool).await;
    runs.claim(&key).await.unwrap();

    let run = serve_until(&runs, &key, going(), once(&asked, |run| run.ended)).await;

    assert!(run.failure.is_some(), "{run:?}");
}
