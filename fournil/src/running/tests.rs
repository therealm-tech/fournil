use domain::config::Component;
use domain::event::Cause;
use domain::ports::runner::{FiledRun, MockRunner, Runs as _};
use sqlx::PgPool;
use store_postgres::credentials::OpeningKey;
use store_postgres::runs::{Runs, SealedRuns};
use store_postgres::testing::{announcement, as_component, run_spec};

use super::*;

mod replicas;

/// The runs as a runner of its own and as the scheduler reach them, one asked for already.
struct World {
    pool: PgPool,
    runs: HeldRuns,
    asked: SealedRuns,
}

impl World {
    async fn one(pool: &PgPool) -> Self {
        let key = OpeningKey::generate();
        let runner = as_component(pool, Component::Runner).await;
        let asked = Runs::new(as_component(pool, Component::Scheduler).await)
            .sealed_to(key.sealing_key().clone());
        let spec = run_spec("r1", 7);
        asked
            .start(&spec, &announcement(&spec), &Cause::start())
            .await
            .unwrap();
        Self {
            runs: Runs::new(runner.clone()).held_with(key),
            pool: runner,
            asked,
        }
    }

    /// Serves `runner` until `done`, and gives what `done` does.
    async fn serve_until<T>(&self, runner: MockRunner, done: impl Future<Output = T>) -> T {
        let shutdown = CancellationToken::new();
        let stop = async {
            let done = done.await;
            shutdown.cancel();
            done
        };
        let repositories = Repositories::new(self.pool.clone());
        let served = serve(&self.runs, &repositories, runner, &shutdown);
        let (served, done) = tokio::join!(served, stop);
        served.unwrap();
        done
    }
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

/// A runner that keeps nothing outside its runs.
fn tidy() -> MockRunner {
    let mut runner = MockRunner::new();
    runner
        .expect_unfollowed()
        .returning(|| Box::pin(async { Ok(Vec::new()) }));
    runner
        .expect_keep_mirrors()
        .returning(|_| Box::pin(async { Ok(()) }));
    runner
}

/// A runner whose run goes until it is cancelled, or fournil stops.
fn going() -> MockRunner {
    let stopped = CancellationToken::new();
    let mut runner = tidy();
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
    let mut runner = tidy();
    runner
        .expect_start()
        .returning(move |_| Box::pin(async move { start() }));
    runner.expect_shutdown().returning(|| Box::pin(async {}));
    runner
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn starts_the_run_asked_for_and_says_it_goes(pool: PgPool) {
    let world = World::one(&pool).await;

    let run = world
        .serve_until(going(), once(&world.asked, |run| run.started_at.is_some()))
        .await;

    assert!(!run.ended, "{run:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_a_run_no_longer_wanted_and_says_it_ended(pool: PgPool) {
    let world = World::one(&pool).await;

    let run = world
        .serve_until(going(), async {
            let run = once(&world.asked, |run| run.started_at.is_some()).await.run;
            world.asked.cancel(&run).await.unwrap();
            once(&world.asked, |run| run.ended).await
        })
        .await;

    assert_eq!(run.failure, None);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_a_run_cancelled_while_it_starts(pool: PgPool) {
    let world = World::one(&pool).await;
    let stopped = CancellationToken::new();
    let starting = Arc::new(tokio::sync::Notify::new());
    let mut runner = tidy();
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

    let run = world
        .serve_until(runner, async {
            starting.notified().await;
            world.asked.cancel(&RunId("r1".into())).await.unwrap();
            once(&world.asked, |run| run.ended).await
        })
        .await;

    assert_eq!(run.failure.as_deref(), Some("cancelled"));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn says_why_a_run_did_not_start(pool: PgPool) {
    let world = World::one(&pool).await;
    let runner = failing(|| {
        Err(domain::ports::PortError::Transient(
            "the remote hung up".into(),
        ))
    });

    let run = world
        .serve_until(runner, once(&world.asked, |run| run.ended))
        .await;

    let failure = run.failure.unwrap();
    assert!(failure.contains("the remote hung up"), "{failure}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn ends_a_run_whose_start_panics(pool: PgPool) {
    let world = World::one(&pool).await;

    let run = world
        .serve_until(
            failing(|| panic!("a bug")),
            once(&world.asked, |run| run.ended),
        )
        .await;

    assert!(run.failure.is_some(), "{run:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_the_runs_still_going_when_fournil_stops(pool: PgPool) {
    let world = World::one(&pool).await;

    world
        .serve_until(going(), once(&world.asked, |run| run.started_at.is_some()))
        .await;

    assert!(world.asked.list().await.unwrap()[0].ended);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn interrupts_a_run_ended_without_it(pool: PgPool) {
    let world = World::one(&pool).await;
    let (interrupted, seen) = (CancellationToken::new(), CancellationToken::new());
    let mut runner = tidy();
    runner
        .expect_start()
        .returning(|_| Box::pin(async { Ok(()) }));
    let ended = interrupted.clone();
    runner.expect_ended().returning(move |_| {
        let ended = ended.clone();
        Box::pin(async move { ended.cancelled().await })
    });
    let (interrupt, tell) = (interrupted.clone(), seen.clone());
    runner.expect_interrupt().returning(move |_| {
        interrupt.cancel();
        tell.cancel();
        Box::pin(async {})
    });
    runner.expect_cancel().never();
    runner.expect_shutdown().returning(|| Box::pin(async {}));

    let stopped = world
        .serve_until(runner, async {
            once(&world.asked, |run| run.started_at.is_some()).await;
            sqlx::query("UPDATE runs SET ended_at = now()")
                .execute(&pool)
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(15), seen.cancelled()).await
        })
        .await;

    assert!(stopped.is_ok(), "the run went on");
}

fn followed() -> (Following, CancellationToken) {
    let following = Following::default();
    let lost = CancellationToken::new();
    let run = Followed {
        stop: CancellationToken::new(),
        lost: lost.clone(),
        held_at: Instant::now(),
    };
    following.lock().insert(RunId("r1".into()), run);
    (following, lost)
}

#[tokio::test(start_paused = true)]
async fn stops_a_run_before_the_scheduler_ends_it_when_the_database_is_silent() {
    let (following, lost) = followed();
    let since = Instant::now();

    tokio::select! {
        never = let_go(&following) => match never {},
        () = lost.cancelled() => {}
    }

    let stop_grace = domain::config::RunnerConfig::default().stop_grace;
    assert!(since.elapsed() + stop_grace < PATIENCE);
}

#[tokio::test(start_paused = true)]
async fn keeps_a_run_the_database_said_it_holds() {
    let (following, lost) = followed();
    let run = RunId("r1".into());
    let held = HeldRun {
        run: run.clone(),
        wanted: true,
        renewed: true,
    };
    tokio::time::advance(LET_GO).await;

    following.renewed(&[run], &[held], Instant::now());
    following.let_go();

    assert!(!lost.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn stops_a_run_whose_lease_stays_unrenewed() {
    let (following, lost) = followed();
    let run = RunId("r1".into());
    let held = HeldRun {
        run: run.clone(),
        wanted: true,
        renewed: false,
    };
    tokio::time::advance(LET_GO).await;

    following.renewed(&[run], &[held], Instant::now());
    following.let_go();

    assert!(lost.is_cancelled());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn removes_what_a_dead_runner_left_and_nothing_of_a_live_one(pool: PgPool) {
    let world = World::one(&pool).await;
    world.runs.claim(&[], &[]).await.unwrap();
    let mut runner = MockRunner::new();
    let left = ["r1", "dead"].map(|run| RunId(run.into()));
    runner.expect_unfollowed().returning(move || {
        let left = left.to_vec();
        Box::pin(async move { Ok(left) })
    });
    runner
        .expect_discard()
        .withf(|run| run.0 == "dead")
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));

    let discarded = discard(&world.runs, &runner).await;

    assert_eq!(discarded, Ok(()));
}

/// A runner none of whose runs ever starts, and that keeps those it is given.
fn stuck() -> (MockRunner, Arc<Mutex<Vec<RunId>>>) {
    let given = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&given);
    let mut runner = tidy();
    runner.expect_start().returning(move |spec| {
        kept.lock().unwrap().push(spec.run);
        Box::pin(std::future::pending())
    });
    runner.expect_shutdown().returning(|| Box::pin(async {}));
    (runner, given)
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn starts_the_runs_of_each_workspace_in_turn_and_two_of_one_at_most(pool: PgPool) {
    let world = World::one(&pool).await;
    for (id, issue, workspace) in [("r2", 8, 1), ("r3", 9, 1), ("other", 10, 2)] {
        let mut spec = run_spec(id, issue);
        spec.charge.workspace = Uuid::from_u128(workspace);
        let started = announcement(&spec);
        world
            .asked
            .start(&spec, &started, &Cause::start())
            .await
            .unwrap();
    }
    let (runner, given) = stuck();
    let shutdown = CancellationToken::new();

    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        serve(
            &world.runs,
            &Repositories::new(world.pool.clone()),
            runner,
            &shutdown,
        ),
    )
    .await;

    let given: Vec<_> = given
        .lock()
        .unwrap()
        .iter()
        .map(|run| run.0.clone())
        .collect();
    assert_eq!(given, ["r1", "other", "r2"]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_a_run_that_takes_too_long_to_start(pool: PgPool) {
    let world = World::one(&pool).await;
    let stopped = CancellationToken::new();
    let mut runner = tidy();
    let stop = stopped.clone();
    runner.expect_start().returning(move |_| {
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
    let spec = world.runs.claim(&[], &[]).await.unwrap().unwrap();
    let place = Arc::new(Starts::default()).take(spec.charge.workspace);
    let ends = Ends {
        stop: CancellationToken::new(),
        lost: CancellationToken::new(),
        shutdown: CancellationToken::new(),
    };

    let runs = world.runs.clone();
    follow(runs, Arc::new(runner), spec, place, Duration::ZERO, ends).await;

    let run = world.asked.list().await.unwrap().remove(0);
    assert_eq!(run.failure.as_deref(), Some("it took too long to start"));
}
