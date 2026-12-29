//! Runners of their own, each with its directory and its key alone, on the same database: what one
//! leaves reaches the others through PostgreSQL and nothing else.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use domain::config::GitIdentity;
use domain::outcome::{AuthorOutcome, Outcome};
use domain::ports::PortResult;
use domain::ports::artifacts::ArtifactStore as _;
use domain::ports::engine::{EngineEvent, Invocation, MockEngine, MockStreamReader};
use domain::ports::gateway::{Metered, MockModelGateway};
use domain::run::{CommitId, RunDirs, RunEnd, SessionId};
use runner_local::host::{Host, Layout};
use runner_local::{Directory, Env, Git, HostRunner, LocalRunnerConfig, Processes};
use store_postgres::artifacts::PgArtifactStore;
use tokio::runtime::Runtime;

use super::*;

const SESSION: &str = "sessions/s1/t.jsonl";

/// Goes on until it is killed, once its session is written.
const ENDLESS: &str = "mkdir -p \"$STATE/sessions/s1\"; echo said > \"$STATE/sessions/s1/t.jsonl\"; \
                       echo session; sleep 60 & wait";
/// Says what it finds of a session, and that it ran.
const QUICK: &str = "echo ran >> \"$OUT\"; cat \"$STATE/sessions/s1/t.jsonl\" >> \"$OUT\" 2>/dev/null; \
                     echo needs_input";

/// Processes whose places, like containers, outlive the runner that started them.
#[derive(Clone)]
struct Lasting {
    processes: Processes,
    places: Arc<Mutex<BTreeSet<RunId>>>,
}

impl Host for Lasting {
    type Place = Directory;

    fn dirs(&self, layout: &Layout) -> RunDirs {
        self.processes.dirs(layout)
    }

    async fn prepare(
        &self,
        git: &Git,
        layout: &Layout,
        invocation: Invocation,
        env: Env,
    ) -> PortResult<Directory> {
        self.places.lock().unwrap().insert(layout.run.clone());
        self.processes.prepare(git, layout, invocation, env).await
    }

    fn places(&self) -> impl Future<Output = PortResult<Vec<RunId>>> + Send {
        let places = self.places.lock().unwrap().iter().cloned().collect();
        std::future::ready(Ok(places))
    }

    fn discard(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send {
        self.places.lock().unwrap().remove(run);
        std::future::ready(Ok(()))
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs(["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_NAME"), "Test")))
        .envs(["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_EMAIL"), "test@example.com")))
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// An engine that runs `script` with `sh`, `$STATE` its state and `$OUT` the run's file in `out`.
fn engine(script: &str, out: PathBuf) -> MockEngine {
    let script = script.to_owned();
    let mut engine = MockEngine::new();
    engine
        .expect_holds_session()
        .returning(|path, _| path == Path::new(SESSION));
    engine
        .expect_invocation()
        .returning(move |spec, dirs| Invocation {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.clone()],
            env: vec![
                ("STATE".into(), dirs.engine_state.display().to_string()),
                ("OUT".into(), out.join(&spec.run.0).display().to_string()),
            ],
            secret_env: Vec::new(),
            stdin: None,
            files: Vec::new(),
        });
    engine.expect_reader().returning(|_| {
        let mut reader = MockStreamReader::new();
        reader.expect_read_line().returning(|line| {
            let session = SessionId("s1".into());
            Ok(match line {
                "session" => Some(EngineEvent::SessionStarted { session }),
                "needs_input" => Some(EngineEvent::Finished {
                    outcome: Outcome::Author(AuthorOutcome::NeedsInput {
                        questions: vec!["Which file?".into()],
                    }),
                    session,
                }),
                _ => None,
            })
        });
        reader
    });
    engine
}

fn gateway() -> MockModelGateway {
    let mut gateway = MockModelGateway::new();
    gateway
        .expect_forget()
        .returning(|_| Box::pin(std::future::ready(Ok(()))));
    gateway
        .expect_used()
        .returning(|_, _| Box::pin(std::future::pending()));
    gateway
        .expect_close()
        .returning(|_| Box::pin(std::future::ready(Ok(Metered::default()))));
    gateway
}

/// The database, the forge, and what the engines say of themselves.
struct Factory {
    pool: PgPool,
    dir: tempfile::TempDir,
    base: CommitId,
    key: OpeningKey,
    asked: SealedRuns,
    artifacts: PgArtifactStore,
    /// What every replica starts its runs on, as a Docker host.
    host: Lasting,
}

/// A runner in a runtime of its own, whose end is that of a killed process: nothing it had
/// planned happens.
struct Replica(Option<Runtime>);

impl Replica {
    fn kill(mut self) {
        self.0.take().unwrap().shutdown_background();
    }
}

impl Drop for Replica {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

impl Factory {
    async fn new(pool: PgPool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let forge = dir.path().join("forge");
        std::fs::create_dir_all(&forge).unwrap();
        std::fs::create_dir_all(dir.path().join("out")).unwrap();
        git(&forge, &["init", "--quiet", "--initial-branch=main"]);
        git(
            &forge,
            &["commit", "--quiet", "--allow-empty", "--message", "first"],
        );
        let base = CommitId(git(&forge, &["rev-parse", "HEAD"]));
        let key = OpeningKey::generate();
        let scheduler = as_component(&pool, Component::Scheduler).await;
        Self {
            asked: Runs::new(scheduler.clone()).sealed_to(key.sealing_key().clone()),
            artifacts: PgArtifactStore::new(scheduler),
            host: Lasting {
                processes: Processes::new("mise".into(), GitIdentity::default()),
                places: Arc::default(),
            },
            pool,
            dir,
            base,
            key,
        }
    }

    /// Starts a runner whose engines run `script`, in the directory `name` of its own.
    fn replica(&self, name: &str, script: &str) -> Replica {
        let mut config = LocalRunnerConfig::new(self.dir.path().join(name));
        config.stop_grace = Duration::from_millis(200);
        let engine = engine(script, self.dir.path().join("out"));
        let (pool, key, host) = (self.pool.clone(), self.key.clone(), self.host.clone());
        let runtime = Runtime::new().unwrap();
        runtime.spawn(async move {
            let pool = as_component(&pool, Component::Runner).await;
            let artifacts = PgArtifactStore::new(pool.clone());
            let runner = HostRunner::with_host(config, host, engine, artifacts, gateway());
            let runs = Runs::new(pool.clone()).held_with(key);
            serve(
                &runs,
                &Repositories::new(pool),
                runner,
                &CancellationToken::new(),
            )
            .await
        });
        Replica(Some(runtime))
    }

    async fn ask(&self, run: &str, issue: u64, resume: Option<&str>) {
        let mut spec = run_spec(run, issue);
        spec.workspace.mirrors.clear();
        spec.resume = resume.map(|session| SessionId(session.into()));
        let target = &mut spec.workspace.target;
        target.remote.url = self.dir.path().join("forge").display().to_string();
        target.base = self.base.clone();
        target.checkout.clone_from(&self.base.0);
        let started = announcement(&spec);
        self.asked
            .start(&spec, &started, &Cause::start())
            .await
            .unwrap();
    }

    /// Completes once the database says of `run` what `stands` looks for.
    async fn until(&self, run: &str, stands: impl Fn(&FiledRun) -> bool) -> FiledRun {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let listed = self.asked.list().await.unwrap();
                if let Some(run) = listed.into_iter().find(|r| r.run.0 == run && stands(r)) {
                    return run;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the run never stood so")
    }

    async fn until_session_is_stored(&self, run: &str) {
        let run = RunId(run.into());
        tokio::time::timeout(Duration::from_secs(20), async {
            while self.artifacts.state_files(&run).await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the session was never stored");
    }

    /// What the scheduler does before a tick, once a dead runner has been silent long enough.
    async fn end_abandoned(&self) {
        sqlx::query("UPDATE runs SET renewed_at = now() - make_interval(secs => $1)")
            .bind((PATIENCE * 2).as_secs_f64())
            .execute(&self.pool)
            .await
            .unwrap();
        self.asked.end_abandoned().await.unwrap();
    }

    async fn end(&self, run: &str) -> Option<RunEnd> {
        let manifest = self.artifacts.manifest(&RunId(run.into())).await.unwrap();
        manifest.unwrap().end
    }

    fn said(&self, run: &str) -> String {
        std::fs::read_to_string(self.dir.path().join("out").join(run)).unwrap_or_default()
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn a_run_whose_runner_is_killed_is_interrupted_cleaned_up_and_resumed_by_another(
    pool: PgPool,
) {
    let factory = Factory::new(pool).await;
    let first = factory.replica("first", ENDLESS);
    factory.ask("r1", 7, None).await;
    factory.until("r1", |run| run.started_at.is_some()).await;
    factory.until_session_is_stored("r1").await;

    first.kill();
    let left = factory.host.places().await.unwrap();
    factory.end_abandoned().await;
    let interrupted = factory.until("r1", |run| run.ended).await;
    let _second = factory.replica("second", QUICK);
    factory.ask("r2", 7, Some("s1")).await;
    let resumed = factory.until("r2", |run| run.ended).await;

    assert_eq!(left, [RunId("r1".into())]);
    assert!(!factory.host.places().await.unwrap().contains(&left[0]));
    assert_eq!(interrupted.failure, None);
    assert_eq!(factory.end("r1").await, None);
    assert_eq!(resumed.failure, None);
    assert_eq!(factory.said("r2"), "ran\nsaid\n");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn two_replicas_run_each_run_once(pool: PgPool) {
    let factory = Factory::new(pool).await;
    let _replicas = ["first", "second"].map(|name| factory.replica(name, QUICK));

    for (run, issue) in [("r1", 7), ("r2", 8), ("r3", 9), ("r4", 10)] {
        factory.ask(run, issue, None).await;
    }

    for run in ["r1", "r2", "r3", "r4"] {
        let ended = factory.until(run, |run| run.ended).await;
        assert_eq!(ended.failure, None, "{run}");
        assert_eq!(factory.said(run), "ran\n", "{run}");
        assert!(
            matches!(factory.end(run).await, Some(RunEnd::Finished { .. })),
            "{run}"
        );
    }
}
