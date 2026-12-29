use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use domain::budget::{Tokens, Usage};
use domain::config::Component;
use domain::outcome::{AuthorOutcome, Outcome};
use domain::ports::broker::BrokerAccess;
use domain::ports::engine::{EngineEvent, Invocation, MockEngine, MockStreamReader, StopReason};
use domain::ports::gateway::{GatewayAccess, Metered, MockModelGateway};
use domain::repo::RepoRef;
use domain::run::{
    Charge, CommitId, GitRemote, LeasedModel, MirrorSpec, Model, ModelApi, RunInput, TargetSpec,
    TicketText, Usd, WorkspaceSpec,
};
use domain::secret::Secret;
use domain::ticket::IssueNumber;
use domain::tools::Tooling;
use sqlx::PgPool;
use store_postgres::artifacts::PgArtifactStore;
use store_postgres::testing::as_component;

use super::*;

type TestRunner = LocalRunner<MockEngine, PgArtifactStore, MockModelGateway>;

/// Runs git in a test repository, away from the configuration of whoever runs the tests.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// A repository on the fake forge, with one commit per file given.
fn forge_repo(root: &Path, name: &str, files: &[(&str, &str)]) -> (PathBuf, Vec<CommitId>) {
    let dir = root.join("forge").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet", "--initial-branch=main"]);
    let commits = files
        .iter()
        .map(|(path, content)| {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, content).unwrap();
            git(&dir, &["add", "."]);
            git(&dir, &["commit", "--quiet", "--message", path]);
            CommitId(git(&dir, &["rev-parse", "HEAD"]))
        })
        .collect();
    (dir, commits)
}

fn remote(dir: &Path) -> GitRemote {
    GitRemote {
        url: dir.display().to_string(),
        username: "x-access-token".into(),
        token: Secret::new("forge-token"),
    }
}

/// A run's usage, priced at `cost`.
fn usage(cost: f64) -> Usage {
    Usage {
        tokens: Tokens(1000),
        cost: Some(Usd(cost)),
    }
}

/// The fake engine's output: one word per line.
fn read_fake_line(line: &str) -> PortResult<Option<EngineEvent>> {
    let session = || SessionId("s1".into());
    Ok(match line {
        "session" => Some(EngineEvent::SessionStarted { session: session() }),
        "done" => Some(EngineEvent::Finished {
            outcome: Outcome::Author(AuthorOutcome::Done {
                summary: "Adds a file.".into(),
            }),
            session: session(),
        }),
        "needs_input" => Some(EngineEvent::Finished {
            outcome: Outcome::Author(AuthorOutcome::NeedsInput {
                questions: vec!["Which file?".into()],
            }),
            session: session(),
        }),
        "budget" => Some(EngineEvent::Stopped {
            reason: StopReason::BudgetSpent,
            session: Some(session()),
        }),
        "garbage" => return Err(PortError::Other("unreadable outcome".into())),
        _ => None,
    })
}

/// The token the gateway hands every run.
const GATEWAY_TOKEN: &str = "fournil-gateway-token";

fn model(id: &str) -> LeasedModel {
    LeasedModel {
        id: Model(id.into()),
        api: ModelApi::Anthropic,
        prices: Some(domain::run::Prices::flat(5.0, 25.0)),
        gateway: GatewayAccess {
            base_url: "http://127.0.0.1:4100/models/anthropic".into(),
            token: Secret::new(GATEWAY_TOKEN),
        },
    }
}

/// A gateway that forgets any run.
fn forgetting_gateway() -> MockModelGateway {
    let mut gateway = MockModelGateway::new();
    gateway
        .expect_forget()
        .returning(|_| Box::pin(std::future::ready(Ok(()))));
    gateway
}

/// A gateway that says every run used what `counted` holds, whatever its engine prints.
fn gateway(counted: &watch::Sender<Metered>) -> MockModelGateway {
    let mut gateway = forgetting_gateway();
    let watched = counted.subscribe();
    gateway.expect_used().returning(move |_, known| {
        let mut watched = watched.clone();
        Box::pin(async move {
            let changed = watched
                .wait_for(|metered| *metered != known)
                .await
                .map(|m| *m);
            match changed {
                Ok(metered) => metered,
                Err(_) => std::future::pending().await,
            }
        })
    });
    let last = counted.subscribe();
    gateway
        .expect_close()
        .returning(move |_| Box::pin(std::future::ready(Ok(*last.borrow()))));
    gateway
}

/// An engine that runs `script` with `sh`, `$STATE` and `$MIRRORS` set to its directories, and
/// `$OUT` to the run's under `out`. A session's files are under `sessions/<session>/`.
fn engine(script: &str, out: PathBuf) -> MockEngine {
    let script = script.to_owned();
    let mut engine = MockEngine::new();
    engine
        .expect_holds_session()
        .returning(|path, session| path.starts_with(Path::new("sessions").join(&session.0)));
    engine.expect_invocation().returning(move |spec, dirs| {
        let out = out.join(&spec.run.0);
        std::fs::create_dir_all(&out).unwrap();
        Invocation {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.clone()],
            env: vec![
                ("OUT".into(), out.display().to_string()),
                (
                    "TOOLS_SHELL".into(),
                    dirs.shell.clone().unwrap_or_default().display().to_string(),
                ),
                ("STATE".into(), dirs.engine_state.display().to_string()),
                ("MIRRORS".into(), dirs.mirrors.display().to_string()),
                (
                    "BROKER".into(),
                    spec.broker
                        .as_ref()
                        .map_or_else(String::new, |b| b.url.clone()),
                ),
            ],
            secret_env: vec![("MODEL_API_KEY".into(), spec.model.gateway.token.clone())],
            stdin: Some("the ticket".into()),
            files: vec![("engine-file".into(), "from the engine".into())],
        }
    });
    engine.expect_reader().returning(|_| {
        let mut reader = MockStreamReader::new();
        reader.expect_read_line().returning(read_fake_line);
        reader
    });
    engine
}

struct Fixture {
    dir: tempfile::TempDir,
    target: PathBuf,
    base: CommitId,
    artifacts: PgArtifactStore,
    /// What the gateway counts for every run.
    counted: watch::Sender<Metered>,
}

impl Fixture {
    async fn new(pool: &PgPool) -> Self {
        Self::with_files(pool, &[("README.md", "shop\n")]).await
    }

    async fn with_files(pool: &PgPool, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (target, commits) = forge_repo(dir.path(), "shop", files);
        let artifacts = PgArtifactStore::new(as_component(pool, Component::Runner).await);
        Self {
            base: commits.last().unwrap().clone(),
            target,
            artifacts,
            dir,
            counted: watch::Sender::new(Metered::default()),
        }
    }

    /// The gateway counts `usage` for every run from now on, which leaves it some to spend.
    fn counting(&self, usage: Usage) {
        self.counted.send_replace(metered(usage));
    }

    /// The gateway counts `usage` for every run from now on, which leaves it nothing to spend.
    fn counting_spent(&self, usage: Usage) {
        self.counted.send_replace(spent(usage));
    }

    fn config(&self) -> LocalRunnerConfig {
        let mut config = LocalRunnerConfig::new(self.dir.path().join("runner"));
        config.stop_grace = Duration::from_millis(200);
        config
    }

    fn runner(&self, script: &str) -> TestRunner {
        self.runner_with(self.config(), script)
    }

    fn runner_with(&self, config: LocalRunnerConfig, script: &str) -> TestRunner {
        self.runner_through(config, script, gateway(&self.counted))
    }

    fn runner_through(
        &self,
        config: LocalRunnerConfig,
        script: &str,
        gateway: MockModelGateway,
    ) -> TestRunner {
        LocalRunner::new(
            config,
            engine(script, self.dir.path().join("out")),
            self.artifacts.clone(),
            gateway,
        )
    }

    fn target(&self) -> TargetSpec {
        TargetSpec {
            repo: RepoRef::new("github.com", "acme/shop"),
            remote: remote(&self.target),
            base: self.base.clone(),
            checkout: self.base.0.clone(),
        }
    }

    fn spec(&self, run: &str) -> RunSpec {
        RunSpec {
            run: RunId(run.into()),
            ticket: TicketId {
                repo: RepoRef::new("github.com", "acme/shop"),
                issue: IssueNumber(7),
            },
            role: Role::Author,
            model: model("claude-opus-5-5"),
            budget: Some(Usd(5.0)),
            charge: Charge {
                workspace: workspace(),
                profile: Some("fast".into()),
                budget: None,
            },
            resume: None,
            workspace: WorkspaceSpec {
                target: self.target(),
                mirrors: Vec::new(),
            },
            input: RunInput::Ticket(TicketText {
                title: "Add a file".into(),
                body: "Add f.txt.".into(),
            }),
            broker_projects: vec![],
            broker: None,
            tooling: Tooling::Default,
        }
    }

    /// Where the engine of `run` leaves what a test looks at, outside the run's directory.
    fn out(&self, run: &str) -> PathBuf {
        self.dir.path().join("out").join(run)
    }

    fn read_out(&self, run: &str, file: &str) -> String {
        std::fs::read_to_string(self.out(run).join(file))
            .unwrap_or_default()
            .trim()
            .to_owned()
    }

    /// What the store keeps of the first file of `run`'s engine state, empty with none.
    async fn stored_session(&self, run: &str) -> String {
        let run = RunId(run.into());
        let Some(file) = self.artifacts.state_files(&run).await.unwrap().pop() else {
            return String::new();
        };
        let bytes = self.artifacts.read_state(&run, &file, 0).await.unwrap();
        String::from_utf8(bytes).unwrap()
    }
}

fn workspace() -> uuid::Uuid {
    uuid::Uuid::from_u128(1)
}

/// Where the runner mirrors the repository `path` of GitHub for [`workspace`].
fn cache(path: &str) -> String {
    format!("runner/cache/{}/github.com/{path}.git", workspace())
}

/// Starts `spec` and waits for its run to end.
async fn run_to_end(runner: &TestRunner, artifacts: &PgArtifactStore, spec: RunSpec) -> Manifest {
    let run = spec.run.clone();
    runner.start(spec).await.unwrap();
    wait_inactive(runner, &run).await;
    artifacts.manifest(&run).await.unwrap().unwrap()
}

async fn wait_inactive(runner: &TestRunner, run: &RunId) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while runner.active().contains(run) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run never ended");
}

async fn wait_for_file(path: &Path) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the engine never got there");
}

/// Waits without yielding: the runner's task, on the test's only thread, reads nothing
/// meanwhile.
fn block_until_exists(path: &Path) {
    let since = std::time::Instant::now();
    while !path.exists() {
        assert!(
            since.elapsed() < Duration::from_secs(30),
            "the engine never got there"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

const COMMIT: &str = "echo session; echo change > f.txt; git add f.txt; \
                      git commit --quiet --message change; echo done";
const LONG: &str = "mkdir -p \"$STATE/sessions/s1\"; echo transcript > \"$STATE/sessions/s1/t_s1.jsonl\"; \
                    echo session; touch \"$OUT/started\"; sleep 30 & wait";

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn records_the_commit_a_review_judges(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session");
    let judged = CommitId("d".repeat(40));
    let mut spec = fx.spec("r1");
    spec.role = Role::Reviewer;
    spec.input = RunInput::Review {
        ticket: TicketText {
            title: "Add a file".into(),
            body: "Add f.txt.".into(),
        },
        head: judged.clone(),
        diff: "+change".into(),
    };

    let manifest = run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(manifest.reviewed, Some(judged));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn bundles_the_commits_of_an_author_who_is_done(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(COMMIT);

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(
        manifest.end,
        Some(RunEnd::Finished {
            outcome: Outcome::Author(AuthorOutcome::Done {
                summary: "Adds a file.".into()
            })
        })
    );
    let bundle = manifest.bundle.unwrap();
    assert_eq!(bundle.base, fx.base);
    let fetched = fx.dir.path().join("fetched.bundle");
    fx.artifacts
        .fetch_bundle(&RunId("r1".into()), &fetched)
        .await
        .unwrap();
    let heads = git(
        fx.dir.path(),
        &["bundle", "list-heads", &fetched.display().to_string()],
    );
    assert_eq!(heads, format!("{} refs/heads/fournil/7", bundle.tip));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn records_the_session_and_cost_of_a_run(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    fx.counting(usage(0.5));
    let runner = fx.runner(SESSION_AND_PLANTED);

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(manifest.session, Some(SessionId("s1".into())));
    assert_eq!(manifest.usage, usage(0.5));
    assert_eq!(manifest.base, fx.base);
    assert!(manifest.ended_at.is_some());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_no_bundle_for_an_author_with_questions(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; echo needs_input");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(matches!(
        manifest.end,
        Some(RunEnd::Finished {
            outcome: Outcome::Author(AuthorOutcome::NeedsInput { .. })
        })
    ));
    assert_eq!(manifest.bundle, None);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn counts_a_done_without_a_commit_as_a_crash(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; echo done");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(matches!(
        manifest.end,
        Some(RunEnd::Crashed { reason }) if reason.contains("committed nothing")
    ));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn records_a_spent_budget(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    fx.counting(usage(1.0));
    let runner = fx.runner("echo session; echo budget");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(manifest.end, Some(RunEnd::BudgetSpent));
    assert_eq!(manifest.usage, usage(1.0));
}

/// `count` tokens, at a dollar the thousand.
fn tokens(count: u32) -> Usage {
    Usage {
        tokens: Tokens(count.into()),
        cost: Some(Usd(f64::from(count) / 1000.0)),
    }
}

fn metered(usage: Usage) -> Metered {
    Metered {
        usage,
        spent: false,
    }
}

fn spent(usage: Usage) -> Metered {
    Metered { usage, spent: true }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_a_run_once_the_gateway_counts_its_budget_spent(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(LONG);
    let mut spec = fx.spec("r1");
    spec.budget = Some(Usd(1.0));
    runner.start(spec).await.unwrap();
    wait_for_file(&fx.out("r1").join("started")).await;
    fx.counting_spent(tokens(1200));

    wait_inactive(&runner, &RunId("r1".into())).await;

    let manifest = fx
        .artifacts
        .manifest(&RunId("r1".into()))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(manifest.end, Some(RunEnd::BudgetSpent));
    assert_eq!(manifest.usage.tokens, Tokens(1200));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn takes_a_run_its_gateway_refused_once_spent_for_one_that_spent_its_budget(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let mut gateway = forgetting_gateway();
    gateway
        .expect_used()
        .returning(|_, _| Box::pin(std::future::pending()));
    gateway
        .expect_close()
        .returning(|_| Box::pin(std::future::ready(Ok(spent(tokens(1200))))));
    let runner = fx.runner_through(fx.config(), "echo session; exit 1", gateway);
    let mut spec = fx.spec("r1");
    spec.budget = Some(Usd(1.0));

    let manifest = run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(manifest.end, Some(RunEnd::BudgetSpent));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn closes_the_run_s_access_to_its_model_at_the_end(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let mut gateway = forgetting_gateway();
    gateway
        .expect_used()
        .returning(|_, _| Box::pin(std::future::pending()));
    gateway
        .expect_close()
        .withf(|run| *run == RunId("r1".into()))
        .times(1)
        .returning(|_| Box::pin(std::future::ready(Ok(Metered::default()))));
    let runner = fx.runner_through(fx.config(), "echo session; echo needs_input", gateway);

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;
}

/// A gateway that reports what `fx` counts, with no close expected yet.
fn gateway_without_close(fx: &Fixture) -> MockModelGateway {
    let mut gateway = forgetting_gateway();
    let watched = fx.counted.subscribe();
    gateway.expect_used().returning(move |_, known| {
        let mut watched = watched.clone();
        Box::pin(async move {
            match watched
                .wait_for(|metered| *metered != known)
                .await
                .map(|m| *m)
            {
                Ok(metered) => metered,
                Err(_) => std::future::pending().await,
            }
        })
    });
    gateway
}

impl Fixture {
    async fn run_through(&self, gateway: MockModelGateway) -> Manifest {
        let runner = self.runner_through(
            self.config(),
            "echo session; sleep 1; echo needs_input",
            gateway,
        );
        run_to_end(&runner, &self.artifacts, self.spec("r1")).await
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_what_the_gateway_last_counted_when_it_cannot_close_the_run(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let mut gateway = gateway_without_close(&fx);
    gateway.expect_close().returning(|_| {
        Box::pin(std::future::ready(Err(PortError::Other(
            "the gateway is gone".into(),
        ))))
    });
    fx.counting(tokens(600));

    let manifest = fx.run_through(gateway).await;

    assert_eq!(manifest.usage.tokens, Tokens(600));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_the_lease_of_a_run_that_used_its_model_but_did_not_start_to_the_scheduler(
    pool: PgPool,
) {
    let fx = Fixture::new(&pool).await;
    let mut gateway = MockModelGateway::new();
    gateway.expect_close().times(1).returning(|_| {
        let usage = Usage {
            tokens: Tokens(1_500),
            cost: None,
        };
        let spent = false;
        Box::pin(std::future::ready(Ok(Metered { usage, spent })))
    });
    gateway.expect_forget().never();
    let runner = fx.runner_through(fx.config(), COMMIT, gateway);
    let mut spec = fx.spec("r1");
    spec.workspace.target.checkout = "no-such-revision".into();

    let result = runner.start(spec).await;

    assert!(result.is_err());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_the_lease_it_cannot_close_to_the_scheduler(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let mut gateway = MockModelGateway::new();
    gateway
        .expect_used()
        .returning(|_, _| Box::pin(std::future::pending()));
    gateway.expect_close().returning(|_| {
        Box::pin(std::future::ready(Err(PortError::Other(
            "the gateway is gone".into(),
        ))))
    });
    gateway.expect_forget().never();

    let manifest = fx.run_through(gateway).await;

    assert!(matches!(manifest.end, Some(RunEnd::Finished { .. })));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn tries_closing_the_run_again_when_the_gateway_fails_for_a_while(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let mut gateway = gateway_without_close(&fx);
    let failed = std::sync::atomic::AtomicBool::new(false);
    gateway.expect_close().times(2).returning(move |_| {
        let closed = if failed.swap(true, std::sync::atomic::Ordering::SeqCst) {
            Ok(metered(tokens(900)))
        } else {
            Err(PortError::Transient("the gateway restarts".into()))
        };
        Box::pin(std::future::ready(closed))
    });
    fx.counting(tokens(600));

    let manifest = fx.run_through(gateway).await;

    assert_eq!(manifest.usage.tokens, Tokens(900));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_a_run_at_once_when_the_gateway_already_counts_its_budget_spent(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    fx.counting_spent(tokens(1200));
    let runner = fx.runner("echo session; sleep 30 & wait");
    let mut spec = fx.spec("r1");
    spec.budget = Some(Usd(1.0));

    let manifest = run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(manifest.end, Some(RunEnd::BudgetSpent));
    assert_eq!(manifest.usage.tokens, Tokens(1200));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn never_stops_a_run_the_gateway_lets_go_on_for_what_it_used(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let used = Usage {
        cost: None,
        ..tokens(9_000_000)
    };
    fx.counting(used);
    let runner = fx.runner("echo session; sleep 0.3; echo needs_input");
    let mut spec = fx.spec("r1");
    spec.budget = None;

    let manifest = run_to_end(&runner, &fx.artifacts, spec).await;

    assert!(matches!(manifest.end, Some(RunEnd::Finished { .. })));
    assert_eq!(manifest.usage, used);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_what_the_gateway_counted_for_a_cancelled_run(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    fx.counting(tokens(600));
    let runner = fx.runner("echo session; touch \"$OUT/used\"; sleep 30 & wait");
    let mut spec = fx.spec("r1");
    spec.budget = Some(Usd(1.0));
    let used = fx.out("r1").join("used");
    runner.start(spec).await.unwrap();
    block_until_exists(&used);

    runner.cancel(&RunId("r1".into())).await.unwrap();

    let manifest = fx
        .artifacts
        .manifest(&RunId("r1".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (manifest.end, manifest.usage.tokens),
        (Some(RunEnd::Cancelled), Tokens(600))
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_what_a_cancelled_engine_printed_before_the_runner_read_it(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(LONG);
    let printed = fx.out("r1").join("started");
    runner.start(fx.spec("r1")).await.unwrap();
    block_until_exists(&printed);

    runner.cancel(&RunId("r1".into())).await.unwrap();

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    assert_eq!(manifest.unwrap().session, Some(SessionId("s1".into())));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn records_no_session_for_an_engine_stopped_before_it_wrote_one(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; touch \"$OUT/printed\"; sleep 30 & wait");
    let printed = fx.out("r1").join("printed");
    runner.start(fx.spec("r1")).await.unwrap();
    block_until_exists(&printed);

    runner.cancel(&RunId("r1".into())).await.unwrap();

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    assert_eq!(manifest.unwrap().session, None);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn writes_the_engine_s_files_into_its_state_before_starting_it(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("cp \"$STATE/engine-file\" \"$OUT/seen\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_out("r1", "seen"), "from the engine");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reports_an_engine_that_exits_without_an_outcome_with_its_error_output(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; echo 'model unreachable' >&2; exit 3");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(matches!(
        manifest.end,
        Some(RunEnd::Crashed { reason }) if reason.contains("model unreachable")
    ));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reports_an_outcome_the_engine_cannot_read(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; echo garbage");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(matches!(
        manifest.end,
        Some(RunEnd::Crashed { reason }) if reason.contains("unreadable outcome")
    ));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn writes_the_manifest_before_start_returns(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(LONG);

    runner.start(fx.spec("r1")).await.unwrap();

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    runner.shutdown().await;
    assert!(matches!(manifest, Some(Manifest { end: None, .. })));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_a_run_as_active_while_its_engine_runs(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(LONG);
    runner.start(fx.spec("r1")).await.unwrap();

    let active = runner.active();

    runner.shutdown().await;
    assert_eq!(active, [RunId("r1".into())]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_start_a_run_already_active(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(LONG);
    runner.start(fx.spec("r1")).await.unwrap();

    let second = runner.start(fx.spec("r1")).await;

    runner.shutdown().await;
    assert!(second.is_err());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_a_cancelled_run_and_everything_it_started(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; sleep 30 & echo $! > \"$OUT/child\"; wait");
    runner.start(fx.spec("r1")).await.unwrap();
    wait_for_file(&fx.out("r1").join("child")).await;

    runner.cancel(&RunId("r1".into())).await.unwrap();

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    assert_eq!(manifest.unwrap().end, Some(RunEnd::Cancelled));
    assert_eq!(runner.active(), []);
    let child = fx.read_out("r1", "child");
    let alive = Command::new("kill").args(["-0", &child]).status().unwrap();
    assert!(!alive.success(), "the agent's child {child} still runs");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn cancels_a_run_it_does_not_know_without_error(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(LONG);

    let result = runner.cancel(&RunId("r1".into())).await;

    assert!(result.is_ok());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_its_engines_when_fournil_stops_and_leaves_them_to_resume(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(LONG);
    runner.start(fx.spec("r1")).await.unwrap();
    wait_for_file(&fx.out("r1").join("started")).await;

    runner.shutdown().await;

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    let manifest = manifest.unwrap();
    assert_eq!(manifest.end, None);
    assert_eq!(manifest.session, Some(SessionId("s1".into())));
    assert_eq!(runner.active(), []);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_new_runs_once_stopping(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(COMMIT);
    runner.shutdown().await;

    let result = runner.start(fx.spec("r1")).await;

    assert!(result.is_err());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_the_engine_only_the_environment_it_needs(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let mut config = fx.config();
    // Cargo sets both for the tests it runs: one is passed through, the other is not.
    config.pass_env = vec!["CARGO_PKG_NAME".into()];
    let runner = fx.runner_with(config, "env > \"$OUT/env\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let env = fx.read_out("r1", "env");
    assert!(env.contains("CARGO_PKG_NAME=runner-local"), "{env}");
    assert!(!env.contains("CARGO_MANIFEST_DIR"), "{env}");
    assert!(env.contains("GIT_CONFIG_GLOBAL=/dev/null"), "{env}");
    assert!(env.contains("GIT_AUTHOR_NAME=fournil"), "{env}");
    assert!(env.lines().any(|l| l.starts_with("PATH=")), "{env}");
    assert!(!env.contains("forge-token"), "{env}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hands_the_engine_its_gateway_token_and_keeps_it_out_of_its_state_and_the_logs(
    pool: PgPool,
) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(&format!(
        "[ \"$MODEL_API_KEY\" = {GATEWAY_TOKEN} ] && touch \"$OUT/had-key\"; \
         cat \"$STATE\"/* | grep {GATEWAY_TOKEN} > \"$OUT/leaked\"; echo needs_input"
    ));
    let logs = Logs::default();
    let _logging = logs.capture();

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(fx.out("r1").join("had-key").exists());
    assert_eq!(fx.read_out("r1", "leaked"), "");
    assert!(
        !serde_json::to_string(&manifest)
            .unwrap()
            .contains(GATEWAY_TOKEN)
    );
    assert_ne!(logs.text(), "");
    assert!(!logs.text().contains(GATEWAY_TOKEN));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_the_mirror_of_a_repository_no_workspace_attaches(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo needs_input");
    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;
    let mirror = fx.dir.path().join(cache("acme/shop"));
    assert!(mirror.exists());

    runner.keep_mirrors(&BTreeSet::new()).await.unwrap();

    assert!(!mirror.exists());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_mirror_of_a_repository_whose_name_differs_by_an_extension(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let (js, _) = forge_repo(fx.dir.path(), "shop.js", &[("index.js", "1")]);
    let runner = fx.runner("echo needs_input");
    let mut spec = fx.spec("r1");
    spec.workspace.mirrors = vec![MirrorSpec {
        repo: RepoRef::new("github.com", "acme/shop.js"),
        remote: remote(&js),
        head: CommitId(git(&js, &["rev-parse", "HEAD"])),
        default_branch: "main".into(),
        description: None,
    }];
    run_to_end(&runner, &fx.artifacts, spec).await;

    runner
        .keep_mirrors(&BTreeSet::from([(
            workspace(),
            RepoRef::new("github.com", "acme/shop"),
        )]))
        .await
        .unwrap();

    assert!(fx.dir.path().join(cache("acme/shop")).exists());
    assert!(!fx.dir.path().join(cache("acme/shop.js")).exists());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn erases_the_mirror_a_workspace_no_longer_attaches_and_another_does(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo needs_input");
    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;
    let other = uuid::Uuid::from_u128(2);

    runner
        .keep_mirrors(&BTreeSet::from([(
            other,
            RepoRef::new("github.com", "acme/shop"),
        )]))
        .await
        .unwrap();

    assert!(!fx.dir.path().join(cache("acme/shop")).exists());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_no_end_to_a_run_it_interrupts(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; touch \"$OUT/started\"; sleep 30 & wait");
    runner.start(fx.spec("r1")).await.unwrap();
    wait_for_file(&fx.out("r1").join("started")).await;

    runner.interrupt(&RunId("r1".into())).await;

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    assert_eq!(manifest.unwrap().end, None);
    assert_eq!(runner.active(), []);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_an_engine_while_the_store_does_not_answer(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(
        "trap 'touch \"$OUT/stopped\"; exit' TERM; touch \"$OUT/started\"; \
         until [ -e \"$OUT/locked\" ]; do sleep 0.05; done; echo session; sleep 30 & wait",
    );
    runner.start(fx.spec("r1")).await.unwrap();
    wait_for_file(&fx.out("r1").join("started")).await;
    let mut locked = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE run_manifests")
        .execute(&mut *locked)
        .await
        .unwrap();
    std::fs::write(fx.out("r1").join("locked"), "").unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (run, left) = (RunId("r1".into()), fx.out("r1").join("stopped"));

    let stopped = tokio::select! {
        () = runner.interrupt(&run) => true,
        () = wait_for_file(&left) => true,
        () = tokio::time::sleep(Duration::from_secs(4)) => false,
    };

    assert!(stopped);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn fetches_a_repository_again_for_another_workspace(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo needs_input");
    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;
    let mut other = fx.spec("r2");
    other.charge.workspace = uuid::Uuid::from_u128(2);
    other.workspace.target.remote = remote(&fx.dir.path().join("unreachable"));

    let started = runner.start(other).await;

    assert!(started.is_err());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn copies_none_of_what_the_repository_s_refs_no_longer_reach(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    git(&fx.target, &["checkout", "--quiet", "-b", "gone"]);
    std::fs::write(fx.target.join("secret.txt"), "deleted").unwrap();
    git(&fx.target, &["add", "secret.txt"]);
    git(&fx.target, &["commit", "--quiet", "--message", "secret"]);
    let gone = git(&fx.target, &["rev-parse", "HEAD"]);
    git(&fx.target, &["checkout", "--quiet", "main"]);
    run_to_end(&fx.runner("echo needs_input"), &fx.artifacts, fx.spec("r1")).await;
    git(&fx.target, &["branch", "--quiet", "-D", "gone"]);
    let runner = fx.runner(&format!(
        "git cat-file -e {gone} 2>/dev/null && echo yes > \"$OUT/reached\"; echo needs_input"
    ));

    run_to_end(&runner, &fx.artifacts, fx.spec("r2")).await;

    assert_eq!(fx.read_out("r2", "reached"), "");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn records_what_the_run_counts_against(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo needs_input");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(manifest.charge, Some(fx.spec("r1").charge));
}

/// Every log line of the current thread, at every level, while `capture`'s guard lives.
#[derive(Clone, Default)]
struct Logs(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl Logs {
    fn capture(&self) -> tracing::subscriber::DefaultGuard {
        let logs = self.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || logs.clone())
            .finish();
        tracing::subscriber::set_default(subscriber)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_the_engine_a_home_of_its_own(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo \"$HOME\" > \"$OUT/home\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let home = fx.read_out("r1", "home");
    assert!(home.trim_end().ends_with("/r1/home"), "{home}");
    assert_ne!(Some(home.trim_end()), std::env::var("HOME").ok().as_deref());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn starts_each_home_as_a_copy_of_the_operator_s_template(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let template = fx.dir.path().join("agent-home");
    std::fs::create_dir_all(template.join(".config")).unwrap();
    std::fs::write(template.join(".config/tool.toml"), "answer = 42\n").unwrap();
    let mut config = fx.config();
    config.home = Some(template);
    let runner = fx.runner_with(
        config,
        "cp \"$HOME/.config/tool.toml\" \"$OUT/tool\"; echo needs_input",
    );

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_out("r1", "tool"), "answer = 42");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn sets_the_operator_s_variables_over_its_own(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let mut config = fx.config();
    config.env = vec![
        ("FOURNIL_IMAGE".into(), "custom".into()),
        ("GIT_AUTHOR_NAME".into(), "agent".into()),
    ];
    let runner = fx.runner_with(config, "env > \"$OUT/env\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let env = fx.read_out("r1", "env");
    assert!(env.contains("FOURNIL_IMAGE=custom"), "{env}");
    assert!(env.contains("GIT_AUTHOR_NAME=agent"), "{env}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hands_the_engine_its_input_on_standard_input(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("cat > \"$OUT/stdin\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_out("r1", "stdin"), "the ticket");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_forge_credential_out_of_the_workspace(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("cat .git/config > \"$OUT/config\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let config = fx.read_out("r1", "config");
    assert!(config.contains("[remote \"origin\"]"), "{config}");
    assert!(!config.contains("forge-token"), "{config}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn continues_a_ticket_from_its_branch_on_the_forge(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    git(&fx.target, &["checkout", "--quiet", "-b", "fournil/7"]);
    std::fs::write(fx.target.join("wip.txt"), "wip").unwrap();
    git(&fx.target, &["add", "wip.txt"]);
    git(&fx.target, &["commit", "--quiet", "--message", "wip"]);
    let tip = git(&fx.target, &["rev-parse", "HEAD"]);
    git(&fx.target, &["checkout", "--quiet", "main"]);
    let runner = fx.runner(
        "git rev-parse HEAD > \"$OUT/head\"; git branch --show-current > \"$OUT/branch\"; \
         echo needs_input",
    );
    let mut spec = fx.spec("r1");
    spec.workspace.target.checkout = "fournil/7".into();

    run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(fx.read_out("r1", "head"), tip);
    assert_eq!(fx.read_out("r1", "branch"), "fournil/7");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn checks_the_base_commit_out_detached_for_a_reviewer(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(
        "git rev-parse HEAD > \"$OUT/head\"; git branch --show-current > \"$OUT/branch\"; \
         echo needs_input",
    );
    let mut spec = fx.spec("r1");
    spec.role = Role::Reviewer;

    run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(fx.read_out("r1", "head"), fx.base.0);
    assert_eq!(fx.read_out("r1", "branch"), "");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hands_the_engine_read_only_mirrors_at_their_heads_with_a_catalogue(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let (lib, commits) = forge_repo(fx.dir.path(), "lib", &[("a", "1"), ("b", "2")]);
    let runner = fx.runner(
        "cp \"$MIRRORS/catalogue.json\" \"$OUT/catalogue.json\"; \
         git -C \"$MIRRORS/github.com/acme/lib.git\" rev-parse main > \"$OUT/head\"; \
         touch \"$MIRRORS/github.com/new\" 2>/dev/null && echo yes > \"$OUT/writable\"; \
         echo needs_input",
    );
    let mut spec = fx.spec("r1");
    spec.workspace.mirrors = vec![MirrorSpec {
        repo: RepoRef::new("github.com", "acme/lib"),
        remote: remote(&lib),
        head: commits[0].clone(),
        default_branch: "main".into(),
        description: Some("Shared code".into()),
    }];

    let manifest = run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(fx.read_out("r1", "head"), commits[0].0);
    assert_eq!(fx.read_out("r1", "writable"), "");
    let catalogue: serde_json::Value =
        serde_json::from_str(&fx.read_out("r1", "catalogue.json")).unwrap();
    assert_eq!(
        catalogue,
        serde_json::json!([{
            "repository": "github.com:acme/lib",
            "path": "github.com/acme/lib.git",
            "default_branch": "main",
            "head": commits[0].0,
            "description": "Shared code",
        }])
    );
    assert_eq!(
        manifest.mirrors,
        [MirrorHead {
            repo: RepoRef::new("github.com", "acme/lib"),
            head: commits[0].clone()
        }]
    );
}

/// What the first run of a ticket leaves in its engine state: the session `s1`, and the files
/// pi would load as configuration or code.
const SESSION_AND_PLANTED: &str = "echo session; \
     mkdir -p \"$STATE/sessions/s1\" \"$STATE/extensions\"; \
     echo transcript > \"$STATE/sessions/s1/t_s1.jsonl\"; \
     echo '{\"packages\": [\"npm:planted\"]}' > \"$STATE/settings.json\"; \
     echo '{\"providers\": {}}' > \"$STATE/models.json\"; \
     echo planted > \"$STATE/AGENTS.md\"; \
     echo planted > \"$STATE/extensions/planted.ts\"; \
     echo needs_input";

/// Runs `script` as the first run of the ticket, then starts `r2`, which resumes `s1`, with
/// `resumed`.
async fn resume_after(fx: &Fixture, script: &str, resumed: &str) -> PortResult<()> {
    run_to_end(&fx.runner(script), &fx.artifacts, fx.spec("r1")).await;
    let second = fx.runner(resumed);
    let mut spec = fx.spec("r2");
    spec.resume = Some(SessionId("s1".into()));
    second.start(spec).await?;
    wait_inactive(&second, &RunId("r2".into())).await;
    Ok(())
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn resumes_a_session_from_its_files_in_the_run_that_held_it(pool: PgPool) {
    let fx = Fixture::new(&pool).await;

    resume_after(
        &fx,
        SESSION_AND_PLANTED,
        "cp \"$STATE/sessions/s1/t_s1.jsonl\" \"$OUT/seen\"; echo needs_input",
    )
    .await
    .unwrap();

    assert_eq!(fx.read_out("r2", "seen"), "transcript");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_behind_what_the_run_that_held_the_session_planted_in_its_engine_state(
    pool: PgPool,
) {
    let fx = Fixture::new(&pool).await;

    resume_after(
        &fx,
        SESSION_AND_PLANTED,
        "for f in settings.json models.json AGENTS.md extensions; do \
           [ -e \"$STATE/$f\" ] && echo \"$f\"; \
         done > \"$OUT/carried\"; echo needs_input",
    )
    .await
    .unwrap();

    assert_eq!(fx.read_out("r2", "carried"), "");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_resume_a_session_whose_run_kept_none_of_its_files(pool: PgPool) {
    let fx = Fixture::new(&pool).await;

    let result = resume_after(
        &fx,
        "echo session; echo planted > \"$STATE/AGENTS.md\"; echo needs_input",
        COMMIT,
    )
    .await;

    assert!(matches!(result, Err(PortError::NotFound(_))), "{result:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_resume_a_session_no_run_holds(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(COMMIT);
    let mut spec = fx.spec("r1");
    spec.resume = Some(SessionId("s0".into()));

    let result = runner.start(spec).await;

    assert!(matches!(result, Err(PortError::NotFound(_))));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_resume_a_session_a_run_of_another_workspace_holds(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    run_to_end(
        &fx.runner(SESSION_AND_PLANTED),
        &fx.artifacts,
        fx.spec("r1"),
    )
    .await;
    let runner = fx.runner("echo needs_input");
    let mut spec = fx.spec("r2");
    spec.resume = Some(SessionId("s1".into()));
    spec.charge.workspace = uuid::Uuid::from_u128(2);

    let result = runner.start(spec).await;

    assert!(matches!(result, Err(PortError::NotFound(_))), "{result:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_run_whose_repository_cannot_be_fetched(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(COMMIT);
    let mut spec = fx.spec("r1");
    spec.workspace.target.remote = remote(&fx.dir.path().join("nowhere"));

    let result = runner.start(spec).await;

    assert!(matches!(result, Err(PortError::Transient(_))));
    assert_eq!(runner.active(), []);
    assert_eq!(
        fx.artifacts.manifest(&RunId("r1".into())).await.unwrap(),
        None
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn removes_the_run_directory_once_the_run_ends(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(COMMIT);

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(!fx.dir.path().join("runner/runs/r1").exists());
}

/// `config` with a mise on the runs' `PATH` that records how it was called, gives a variable to
/// the commands, and installs with `install`.
fn with_mise(mut config: LocalRunnerConfig, dir: &Path, install: &str) -> LocalRunnerConfig {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let mise = bin.join("mise");
    std::fs::write(
        &mise,
        format!(
            "#!/bin/sh\n\
             echo \"$1 $MISE_TRUSTED_CONFIG_PATHS $MISE_DATA_DIR\" >> '{log}'\n\
             case \"$1\" in install) {install} ;; env) echo 'export FROM_MISE=yes' ;; esac\n",
            log = dir.join("mise.log").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&mise, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    config.env.push(("PATH".to_owned(), path));
    config
}

/// A `mise.toml` setting a variable, which the fake mise gives back.
const MISE_ENV: (&str, &str) = ("mise.toml", "[env]\nFROM_MISE = \"yes\"\n");

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_the_agent_s_commands_the_tools_of_the_ticket_repository(pool: PgPool) {
    let fx = Fixture::with_files(&pool, &[MISE_ENV]).await;
    let config = with_mise(fx.config(), fx.dir.path(), "exit 0");
    let runner = fx.runner_with(
        config,
        "\"$TOOLS_SHELL\" -c 'echo \"$FROM_MISE\"' > \"$OUT/command\"; echo needs_input",
    );

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_out("r1", "command"), "yes");
    let log = std::fs::read_to_string(fx.dir.path().join("mise.log")).unwrap();
    let calls: Vec<Vec<_>> = log.lines().map(|l| l.split(' ').collect()).collect();
    let steps: Vec<_> = calls.iter().map(|call| call[0]).collect();
    assert_eq!(steps, ["install", "env"]);
    for call in calls {
        assert!(call[1].ends_with("/runs/r1/workspace"), "{call:?}");
        assert!(
            !call[2].is_empty() && !call[2].contains("/runs/r1/"),
            "{call:?}"
        );
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_the_engine_no_variable_the_repository_declares(pool: PgPool) {
    let fx = Fixture::with_files(&pool, &[MISE_ENV]).await;
    let config = with_mise(fx.config(), fx.dir.path(), "exit 0");
    let runner = fx.runner_with(config, "env > \"$OUT/env\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let env = fx.read_out("r1", "env");
    assert_eq!(of_mise(&env), [] as [&str; 0]);
    assert!(!env.contains("BASH_ENV="), "{env}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn prepares_nothing_for_a_repository_without_tooling(pool: PgPool) {
    let fx = Fixture::with_files(&pool, &[MISE_ENV]).await;
    let config = with_mise(fx.config(), fx.dir.path(), "exit 0");
    let runner = fx.runner_with(
        config,
        "echo \"$TOOLS_SHELL\" > \"$OUT/shell\"; echo needs_input",
    );
    let mut spec = fx.spec("r1");
    spec.tooling = Tooling::None;

    run_to_end(&runner, &fx.artifacts, spec).await;

    assert!(!fx.dir.path().join("mise.log").exists());
    assert_eq!(fx.read_out("r1", "shell"), "");
}

/// The variables of `env` that come from mise.
fn of_mise(env: &str) -> Vec<&str> {
    env.lines()
        .filter(|l| l.starts_with("MISE_") || l.starts_with("FROM_MISE="))
        .collect()
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn ends_a_run_whose_tools_cannot_be_prepared_before_its_engine_starts(pool: PgPool) {
    let fx = Fixture::with_files(&pool, &[MISE_ENV]).await;
    let config = with_mise(fx.config(), fx.dir.path(), "echo no such tool >&2; exit 1");
    let runner = fx.runner_with(config, "touch \"$OUT/started\"; echo needs_input");

    let started = runner.start(fx.spec("r1")).await;

    assert!(started.is_err());
    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    let manifest = manifest.unwrap();
    assert!(
        matches!(&manifest.end, Some(RunEnd::ToolsUnavailable { reason }) if reason.contains("no such tool")),
        "{:?}",
        manifest.end
    );
    assert!(manifest.ended_at.is_some());
    assert!(!fx.dir.path().join("out/r1/started").exists());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn runs_nothing_of_the_repository_for_a_spec_check_or_a_reviewer(pool: PgPool) {
    for role in [Role::SpecCheck, Role::Reviewer] {
        let fx = Fixture::with_files(&pool, &[MISE_ENV]).await;
        let config = with_mise(fx.config(), fx.dir.path(), "exit 0");
        let runner = fx.runner_with(config, "env > \"$OUT/env\"; echo needs_input");
        let mut spec = fx.spec("r1");
        spec.role = role;

        run_to_end(&runner, &fx.artifacts, spec).await;

        assert!(
            !fx.dir.path().join("mise.log").exists(),
            "{role:?} ran mise"
        );
        let env = fx.read_out("r1", "env");
        assert_eq!(of_mise(&env), [] as [&str; 0], "{role:?}");
        assert!(!env.contains("BASH_ENV="), "{role:?}");
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn installs_nothing_for_a_repository_that_declares_no_tool(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let config = with_mise(fx.config(), fx.dir.path(), "exit 0");
    let runner = fx.runner_with(config, "echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(!fx.dir.path().join("mise.log").exists());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hands_the_engine_the_broker_access_of_its_spec(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; echo \"$BROKER\" > \"$OUT/broker\"; echo needs_input");
    let mut spec = fx.spec("r1");
    spec.broker = Some(BrokerAccess {
        url: "http://127.0.0.1:4000/mcp".into(),
        token: Secret::new("t"),
        unread: Vec::new(),
    });

    run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(fx.read_out("r1", "broker"), "http://127.0.0.1:4000/mcp");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hands_the_engine_no_broker_when_its_spec_has_none(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; echo \"[$BROKER]\" > \"$OUT/broker\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_out("r1", "broker"), "[]");
}

/// Waits until the store holds a file of `run`'s engine state.
async fn wait_recorded(fx: &Fixture, run: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while fx.stored_session(run).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the session was never recorded");
}

/// An engine that writes a line of its session, then goes on.
const TALKING: &str = "echo session; mkdir -p \"$STATE/sessions/s1\"; \
                       echo first > \"$STATE/sessions/s1/t_s1.jsonl\"; sleep 30 & wait";
const READ_SESSION: &str = "cp \"$STATE/sessions/s1/t_s1.jsonl\" \"$OUT/seen\"; echo needs_input";

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stores_the_session_as_the_engine_writes_it(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(TALKING);
    runner.start(fx.spec("r1")).await.unwrap();

    wait_recorded(&fx, "r1").await;

    let stored = fx.stored_session("r1").await;
    let active = runner.active();
    runner.shutdown().await;
    assert_eq!(stored, "first\n");
    assert_eq!(active, [RunId("r1".into())]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stores_nothing_of_the_engine_s_state_but_its_session(pool: PgPool) {
    let fx = Fixture::new(&pool).await;

    run_to_end(
        &fx.runner(SESSION_AND_PLANTED),
        &fx.artifacts,
        fx.spec("r1"),
    )
    .await;

    let files = fx.artifacts.state_files(&RunId("r1".into())).await.unwrap();
    assert_eq!(files, [PathBuf::from("sessions/s1/t_s1.jsonl")]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stores_the_whole_session_of_a_run_it_stops(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(TALKING);
    runner.start(fx.spec("r1")).await.unwrap();
    wait_recorded(&fx, "r1").await;
    let session = fx
        .dir
        .path()
        .join("runner/runs/r1/engine/sessions/s1/t_s1.jsonl");
    std::fs::write(session, "rewritten\nand longer\n").unwrap();

    runner.shutdown().await;

    assert_eq!(fx.stored_session("r1").await, "rewritten\nand longer\n");
}

/// What another process with an empty state directory sees when it resumes `s1` in `r2`.
async fn resumed_elsewhere(fx: &Fixture, pool: &PgPool) -> String {
    let mut elsewhere = Fixture::new(pool).await;
    elsewhere.target.clone_from(&fx.target);
    elsewhere.base.clone_from(&fx.base);
    let runner = elsewhere.runner(READ_SESSION);
    let mut spec = elsewhere.spec("r2");
    spec.resume = Some(SessionId("s1".into()));
    run_to_end(&runner, &elsewhere.artifacts, spec).await;
    elsewhere.read_out("r2", "seen")
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn resumes_a_session_another_process_saved_from_an_empty_state_directory(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    run_to_end(
        &fx.runner(SESSION_AND_PLANTED),
        &fx.artifacts,
        fx.spec("r1"),
    )
    .await;

    let seen = resumed_elsewhere(&fx, &pool).await;

    assert_eq!(seen, "transcript");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn resumes_elsewhere_the_session_of_a_run_that_never_ended(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(TALKING);
    runner.start(fx.spec("r1")).await.unwrap();
    wait_recorded(&fx, "r1").await;

    let seen = resumed_elsewhere(&fx, &pool).await;

    runner.shutdown().await;
    assert_eq!(seen, "first");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn resumes_from_the_run_before_one_killed_with_none_of_the_session_s_files(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let first = run_to_end(
        &fx.runner(SESSION_AND_PLANTED),
        &fx.artifacts,
        fx.spec("r1"),
    )
    .await;
    let killed = Manifest {
        run: RunId("r1-killed".into()),
        started_at: jiff::Timestamp::now(),
        ended_at: None,
        end: None,
        ..first
    };
    fx.artifacts.save_manifest(&killed).await.unwrap();

    let seen = resumed_elsewhere(&fx, &pool).await;

    assert_eq!(seen, "transcript");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn removes_the_directories_of_the_runs_a_killed_fournil_left(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let left = fx.dir.path().join("runner/runs/r0/engine");
    std::fs::create_dir_all(&left).unwrap();

    fx.runner(COMMIT).discard_left_runs().await;

    assert!(!left.exists());
}

#[tokio::test(start_paused = true)]
async fn stores_what_a_run_left_once_the_store_answers_again() {
    let tries = std::sync::atomic::AtomicU32::new(0);

    let stored = insist(&RunId("r1".into()), || {
        let answer = if tries.fetch_add(1, Ordering::SeqCst) < 2 {
            Err(PortError::Transient("the database restarts".into()))
        } else {
            Ok(())
        };
        std::future::ready(answer)
    })
    .await;

    assert!(stored.is_ok(), "{stored:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn cancels_a_run_whose_agent_put_a_pipe_in_place_of_its_session(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(
        "mkdir -p \"$STATE/sessions/s1\"; echo first > \"$STATE/sessions/s1/t_s1.jsonl\"; \
         echo session; sleep 1; rm \"$STATE/sessions/s1/t_s1.jsonl\"; \
         mkfifo \"$STATE/sessions/s1/t_s1.jsonl\"; touch \"$OUT/started\"; sleep 30 & wait",
    );
    runner.start(fx.spec("r1")).await.unwrap();
    wait_for_file(&fx.out("r1").join("started")).await;
    tokio::time::sleep(session::RECORD_EVERY * 2).await;

    let cancelled =
        tokio::time::timeout(Duration::from_secs(20), runner.cancel(&RunId("r1".into()))).await;

    assert!(matches!(cancelled, Ok(Ok(()))), "{cancelled:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stores_a_few_files_of_a_session_whose_agent_planted_many(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(
        "mkdir -p \"$STATE/sessions/s1\"; \
         for i in $(seq 50); do echo x > \"$STATE/sessions/s1/$i.jsonl\"; done; \
         echo session; echo needs_input",
    );

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let files = fx.artifacts.state_files(&RunId("r1".into())).await.unwrap();
    assert_eq!(files.len(), session::MAX_FILES);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn names_no_session_the_store_refused(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner(
        "mkdir -p \"$STATE/sessions/s1\"; truncate -s 300M \"$STATE/sessions/s1/t_s1.jsonl\"; \
         echo session; echo needs_input",
    );

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(manifest.session, None);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn records_nothing_of_a_resumed_session_until_the_run_names_its_own(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    run_to_end(
        &fx.runner(SESSION_AND_PLANTED),
        &fx.artifacts,
        fx.spec("r1"),
    )
    .await;
    let runner = fx.runner("touch \"$OUT/started\"; sleep 30 & wait");
    let mut spec = fx.spec("r2");
    spec.resume = Some(SessionId("s1".into()));
    runner.start(spec).await.unwrap();
    wait_for_file(&fx.out("r2").join("started")).await;
    tokio::time::sleep(session::RECORD_EVERY * 2).await;

    let recorded = fx.stored_session("r2").await;

    runner.shutdown().await;
    assert_eq!(recorded, "");
}

#[tokio::test(start_paused = true)]
async fn gives_up_storing_what_a_run_left_when_the_store_hangs() {
    let stored = insist(&RunId("r1".into()), std::future::pending::<PortResult<()>>).await;

    assert!(matches!(stored, Err(PortError::Transient(_))), "{stored:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn names_no_session_its_engine_left_no_file_of(pool: PgPool) {
    let fx = Fixture::new(&pool).await;
    let runner = fx.runner("echo session; sleep 1; exit 1");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(manifest.session, None);
}
