use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use artifact_store_local::LocalArtifactStore;
use domain::budget::{Tokens, Usage};
use domain::outcome::{AuthorOutcome, Outcome};
use domain::ports::broker::{BrokerAccess, MockBroker};
use domain::ports::engine::{EngineEvent, Invocation, MockEngine, MockStreamReader, StopReason};
use domain::ports::gateway::{GatewayAccess, Metered, MockModelGateway};
use domain::repo::RepoRef;
use domain::run::{
    Charge, CommitId, GitRemote, LeasedModel, MirrorSpec, Model, ModelApi, RunInput, TargetSpec,
    TicketText, Usd, WorkspaceSpec,
};
use domain::secret::Secret;
use domain::ticket::IssueNumber;

use super::*;

type TestRunner = LocalRunner<MockEngine, LocalArtifactStore, MockBroker, MockModelGateway>;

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

/// An engine that runs `script` with `sh`, `$STATE` and `$MIRRORS` set to its directories. A
/// session's files are under `sessions/<session>/`.
fn engine(script: &str) -> MockEngine {
    let script = script.to_owned();
    let mut engine = MockEngine::new();
    engine
        .expect_holds_session()
        .returning(|path, session| path.starts_with(Path::new("sessions").join(&session.0)));
    engine
        .expect_invocation()
        .returning(move |spec, dirs, broker| Invocation {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.clone()],
            env: vec![
                ("STATE".into(), dirs.engine_state.display().to_string()),
                ("MIRRORS".into(), dirs.mirrors.display().to_string()),
                (
                    "BROKER".into(),
                    broker.map_or_else(String::new, |b| b.url.clone()),
                ),
            ],
            secret_env: vec![("MODEL_API_KEY".into(), spec.model.gateway.token.clone())],
            stdin: Some("the ticket".into()),
            files: vec![("engine-file".into(), "from the engine".into())],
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
    artifacts: LocalArtifactStore,
    /// What the gateway counts for every run.
    counted: watch::Sender<Metered>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_files(&[("README.md", "shop\n")])
    }

    fn with_files(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (target, commits) = forge_repo(dir.path(), "shop", files);
        let artifacts = LocalArtifactStore::new(dir.path().join("artifacts")).unwrap();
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
        let mut broker = MockBroker::new();
        broker.expect_open().never();
        broker.expect_close().return_const(());
        self.runner_reaching(config, script, broker)
    }

    fn runner_reaching(
        &self,
        config: LocalRunnerConfig,
        script: &str,
        broker: MockBroker,
    ) -> TestRunner {
        self.runner_through(config, script, broker, gateway(&self.counted))
    }

    fn runner_through(
        &self,
        config: LocalRunnerConfig,
        script: &str,
        broker: MockBroker,
        gateway: MockModelGateway,
    ) -> TestRunner {
        LocalRunner::new(
            config,
            engine(script),
            self.artifacts.clone(),
            broker,
            gateway,
        )
    }

    fn target(&self) -> TargetSpec {
        TargetSpec {
            repo: RepoRef::new("github", "acme/shop"),
            remote: remote(&self.target),
            base: self.base.clone(),
            checkout: self.base.0.clone(),
        }
    }

    fn spec(&self, run: &str) -> RunSpec {
        RunSpec {
            run: RunId(run.into()),
            ticket: TicketId {
                repo: RepoRef::new("github", "acme/shop"),
                issue: IssueNumber(7),
            },
            role: Role::Author,
            model: model("claude-opus-5-5"),
            budget: Some(Usd(5.0)),
            charge: Charge {
                workspace: uuid::Uuid::from_u128(1),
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
            broker_project: None,
        }
    }

    async fn state(&self, run: &str) -> PathBuf {
        self.artifacts
            .engine_state_dir(&RunId(run.into()))
            .await
            .unwrap()
    }

    async fn read_state(&self, run: &str, file: &str) -> String {
        std::fs::read_to_string(self.state(run).await.join(file))
            .unwrap_or_default()
            .trim()
            .to_owned()
    }
}

/// Starts `spec` and waits for its run to end.
async fn run_to_end(
    runner: &TestRunner,
    artifacts: &LocalArtifactStore,
    spec: RunSpec,
) -> Manifest {
    let run = spec.run.clone();
    runner.start(spec).await.unwrap();
    wait_inactive(runner, &run).await;
    artifacts.manifest(&run).await.unwrap().unwrap()
}

async fn wait_inactive(runner: &TestRunner, run: &RunId) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while runner.list_active().await.unwrap().contains(run) {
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
const LONG: &str = "mkdir -p \"$STATE/sessions/s1\"; touch \"$STATE/sessions/s1/transcript\"; \
                    echo session; touch \"$STATE/started\"; sleep 30 & wait";

#[tokio::test]
async fn records_the_commit_a_review_judges() {
    let fx = Fixture::new();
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

#[tokio::test]
async fn bundles_the_commits_of_an_author_who_is_done() {
    let fx = Fixture::new();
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

#[tokio::test]
async fn records_the_session_and_cost_of_a_run() {
    let fx = Fixture::new();
    fx.counting(usage(0.5));
    let runner = fx.runner(COMMIT);

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(manifest.session, Some(SessionId("s1".into())));
    assert_eq!(manifest.usage, usage(0.5));
    assert_eq!(manifest.base, fx.base);
    assert!(manifest.ended_at.is_some());
}

#[tokio::test]
async fn keeps_no_bundle_for_an_author_with_questions() {
    let fx = Fixture::new();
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

#[tokio::test]
async fn counts_a_done_without_a_commit_as_a_crash() {
    let fx = Fixture::new();
    let runner = fx.runner("echo session; echo done");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(matches!(
        manifest.end,
        Some(RunEnd::Crashed { reason }) if reason.contains("committed nothing")
    ));
}

#[tokio::test]
async fn records_a_spent_budget() {
    let fx = Fixture::new();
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

#[tokio::test]
async fn stops_a_run_once_the_gateway_counts_its_budget_spent() {
    let fx = Fixture::new();
    let runner = fx.runner(LONG);
    let mut spec = fx.spec("r1");
    spec.budget = Some(Usd(1.0));
    runner.start(spec).await.unwrap();
    wait_for_file(&fx.state("r1").await.join("started")).await;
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

#[tokio::test]
async fn takes_a_run_its_gateway_refused_once_spent_for_one_that_spent_its_budget() {
    let fx = Fixture::new();
    let mut gateway = forgetting_gateway();
    gateway
        .expect_used()
        .returning(|_, _| Box::pin(std::future::pending()));
    gateway
        .expect_close()
        .returning(|_| Box::pin(std::future::ready(Ok(spent(tokens(1200))))));
    let mut broker = MockBroker::new();
    broker.expect_close().return_const(());
    let runner = fx.runner_through(fx.config(), "echo session; exit 1", broker, gateway);
    let mut spec = fx.spec("r1");
    spec.budget = Some(Usd(1.0));

    let manifest = run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(manifest.end, Some(RunEnd::BudgetSpent));
}

#[tokio::test]
async fn closes_the_run_s_access_to_its_model_at_the_end() {
    let fx = Fixture::new();
    let mut gateway = forgetting_gateway();
    gateway
        .expect_used()
        .returning(|_, _| Box::pin(std::future::pending()));
    gateway
        .expect_close()
        .withf(|run| *run == RunId("r1".into()))
        .times(1)
        .returning(|_| Box::pin(std::future::ready(Ok(Metered::default()))));
    let mut broker = MockBroker::new();
    broker.expect_close().return_const(());
    let runner = fx.runner_through(
        fx.config(),
        "echo session; echo needs_input",
        broker,
        gateway,
    );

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
        let mut broker = MockBroker::new();
        broker.expect_close().return_const(());
        let runner = self.runner_through(
            self.config(),
            "echo session; sleep 1; echo needs_input",
            broker,
            gateway,
        );
        run_to_end(&runner, &self.artifacts, self.spec("r1")).await
    }
}

#[tokio::test]
async fn keeps_what_the_gateway_last_counted_when_it_cannot_close_the_run() {
    let fx = Fixture::new();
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

#[tokio::test]
async fn leaves_the_lease_of_a_run_that_used_its_model_but_did_not_start_to_the_scheduler() {
    let fx = Fixture::new();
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
    let mut broker = MockBroker::new();
    broker.expect_close().return_const(());
    let runner = fx.runner_through(fx.config(), COMMIT, broker, gateway);
    let mut spec = fx.spec("r1");
    spec.workspace.target.checkout = "no-such-revision".into();

    let result = runner.start(spec).await;

    assert!(result.is_err());
}

#[tokio::test]
async fn leaves_the_lease_it_cannot_close_to_the_scheduler() {
    let fx = Fixture::new();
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

#[tokio::test]
async fn tries_closing_the_run_again_when_the_gateway_fails_for_a_while() {
    let fx = Fixture::new();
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

#[tokio::test]
async fn stops_a_run_at_once_when_the_gateway_already_counts_its_budget_spent() {
    let fx = Fixture::new();
    fx.counting_spent(tokens(1200));
    let runner = fx.runner("echo session; sleep 30 & wait");
    let mut spec = fx.spec("r1");
    spec.budget = Some(Usd(1.0));

    let manifest = run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(manifest.end, Some(RunEnd::BudgetSpent));
    assert_eq!(manifest.usage.tokens, Tokens(1200));
}

#[tokio::test]
async fn never_stops_a_run_the_gateway_lets_go_on_for_what_it_used() {
    let fx = Fixture::new();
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

#[tokio::test]
async fn keeps_what_the_gateway_counted_for_a_cancelled_run() {
    let fx = Fixture::new();
    fx.counting(tokens(600));
    let runner = fx.runner("echo session; touch \"$STATE/used\"; sleep 30 & wait");
    let mut spec = fx.spec("r1");
    spec.budget = Some(Usd(1.0));
    let used = fx.state("r1").await.join("used");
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

#[tokio::test]
async fn keeps_what_a_cancelled_engine_printed_before_the_runner_read_it() {
    let fx = Fixture::new();
    let runner = fx.runner(LONG);
    let printed = fx.state("r1").await.join("started");
    runner.start(fx.spec("r1")).await.unwrap();
    block_until_exists(&printed);

    runner.cancel(&RunId("r1".into())).await.unwrap();

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    assert_eq!(manifest.unwrap().session, Some(SessionId("s1".into())));
    assert_eq!(fx.read_state("r1", host::STDOUT_LOG).await, "session");
}

#[tokio::test]
async fn records_no_session_for_an_engine_stopped_before_it_wrote_one() {
    let fx = Fixture::new();
    let runner = fx.runner("echo session; touch \"$STATE/printed\"; sleep 30 & wait");
    let printed = fx.state("r1").await.join("printed");
    runner.start(fx.spec("r1")).await.unwrap();
    block_until_exists(&printed);

    runner.cancel(&RunId("r1".into())).await.unwrap();

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    assert_eq!(manifest.unwrap().session, None);
}

#[tokio::test]
async fn writes_the_engine_s_files_into_its_state_before_starting_it() {
    let fx = Fixture::new();
    let runner = fx.runner("cp \"$STATE/engine-file\" \"$STATE/seen\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_state("r1", "seen").await, "from the engine");
}

#[tokio::test]
async fn reports_an_engine_that_exits_without_an_outcome_with_its_error_output() {
    let fx = Fixture::new();
    let runner = fx.runner("echo session; echo 'model unreachable' >&2; exit 3");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(matches!(
        manifest.end,
        Some(RunEnd::Crashed { reason }) if reason.contains("model unreachable")
    ));
}

#[tokio::test]
async fn reports_an_outcome_the_engine_cannot_read() {
    let fx = Fixture::new();
    let runner = fx.runner("echo session; echo garbage");

    let manifest = run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(matches!(
        manifest.end,
        Some(RunEnd::Crashed { reason }) if reason.contains("unreadable outcome")
    ));
}

#[tokio::test]
async fn writes_the_manifest_before_start_returns() {
    let fx = Fixture::new();
    let runner = fx.runner(LONG);

    runner.start(fx.spec("r1")).await.unwrap();

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    runner.shutdown().await;
    assert!(matches!(manifest, Some(Manifest { end: None, .. })));
}

#[tokio::test]
async fn lists_a_run_as_active_while_its_engine_runs() {
    let fx = Fixture::new();
    let runner = fx.runner(LONG);
    runner.start(fx.spec("r1")).await.unwrap();

    let active = runner.list_active().await.unwrap();

    runner.shutdown().await;
    assert_eq!(active, [RunId("r1".into())]);
}

#[tokio::test]
async fn refuses_to_start_a_run_already_active() {
    let fx = Fixture::new();
    let runner = fx.runner(LONG);
    runner.start(fx.spec("r1")).await.unwrap();

    let second = runner.start(fx.spec("r1")).await;

    runner.shutdown().await;
    assert!(second.is_err());
}

#[tokio::test]
async fn stops_a_cancelled_run_and_everything_it_started() {
    let fx = Fixture::new();
    let runner = fx.runner("echo session; sleep 30 & echo $! > \"$STATE/child\"; wait");
    runner.start(fx.spec("r1")).await.unwrap();
    wait_for_file(&fx.state("r1").await.join("child")).await;

    runner.cancel(&RunId("r1".into())).await.unwrap();

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    assert_eq!(manifest.unwrap().end, Some(RunEnd::Cancelled));
    assert_eq!(runner.list_active().await.unwrap(), []);
    let child = fx.read_state("r1", "child").await;
    let alive = Command::new("kill").args(["-0", &child]).status().unwrap();
    assert!(!alive.success(), "the agent's child {child} still runs");
}

#[tokio::test]
async fn cancels_a_run_it_does_not_know_without_error() {
    let fx = Fixture::new();
    let runner = fx.runner(LONG);

    let result = runner.cancel(&RunId("r1".into())).await;

    assert!(result.is_ok());
}

#[tokio::test]
async fn stops_its_engines_when_fournil_stops_and_leaves_them_to_resume() {
    let fx = Fixture::new();
    let runner = fx.runner(LONG);
    runner.start(fx.spec("r1")).await.unwrap();
    wait_for_file(&fx.state("r1").await.join("started")).await;

    runner.shutdown().await;

    let manifest = fx.artifacts.manifest(&RunId("r1".into())).await.unwrap();
    let manifest = manifest.unwrap();
    assert_eq!(manifest.end, None);
    assert_eq!(manifest.session, Some(SessionId("s1".into())));
    assert_eq!(runner.list_active().await.unwrap(), []);
}

#[tokio::test]
async fn refuses_new_runs_once_stopping() {
    let fx = Fixture::new();
    let runner = fx.runner(COMMIT);
    runner.shutdown().await;

    let result = runner.start(fx.spec("r1")).await;

    assert!(result.is_err());
}

#[tokio::test]
async fn gives_the_engine_only_the_environment_it_needs() {
    let fx = Fixture::new();
    let mut config = fx.config();
    // Cargo sets both for the tests it runs: one is passed through, the other is not.
    config.pass_env = vec!["CARGO_PKG_NAME".into()];
    let runner = fx.runner_with(config, "env > \"$STATE/env\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let env = fx.read_state("r1", "env").await;
    assert!(env.contains("CARGO_PKG_NAME=runner-local"), "{env}");
    assert!(!env.contains("CARGO_MANIFEST_DIR"), "{env}");
    assert!(env.contains("GIT_CONFIG_GLOBAL=/dev/null"), "{env}");
    assert!(env.contains("GIT_AUTHOR_NAME=fournil"), "{env}");
    assert!(env.lines().any(|l| l.starts_with("PATH=")), "{env}");
    assert!(!env.contains("forge-token"), "{env}");
}

#[tokio::test]
async fn hands_the_engine_its_gateway_token_and_keeps_it_out_of_the_artifacts_and_the_logs() {
    let fx = Fixture::new();
    let runner = fx.runner(
        "[ \"$MODEL_API_KEY\" = fournil-gateway-token ] && touch \"$STATE/had-key\"; echo needs_input",
    );
    let logs = Logs::default();
    let _logging = logs.capture();

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(fx.state("r1").await.join("had-key").exists());
    assert_eq!(
        files_holding(&fx.dir.path().join("artifacts"), GATEWAY_TOKEN),
        Vec::<PathBuf>::new()
    );
    assert_ne!(logs.text(), "");
    assert!(!logs.text().contains(GATEWAY_TOKEN));
}

#[tokio::test]
async fn forgets_the_mirror_of_a_repository() {
    let fx = Fixture::new();
    let runner = fx.runner("echo needs_input");
    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;
    let mirror = fx.dir.path().join("runner/cache/github/acme/shop.git");
    assert!(mirror.exists());

    runner
        .forget_repository(&RepoRef::new("github", "acme/shop"))
        .await
        .unwrap();

    assert!(!mirror.exists());
}

#[tokio::test]
async fn keeps_the_mirror_of_a_repository_whose_name_differs_by_an_extension() {
    let fx = Fixture::new();
    let (js, _) = forge_repo(fx.dir.path(), "shop.js", &[("index.js", "1")]);
    let runner = fx.runner("echo needs_input");
    let mut spec = fx.spec("r1");
    spec.workspace.mirrors = vec![MirrorSpec {
        repo: RepoRef::new("github", "acme/shop.js"),
        remote: remote(&js),
        head: CommitId(git(&js, &["rev-parse", "HEAD"])),
        default_branch: "main".into(),
        description: None,
    }];
    run_to_end(&runner, &fx.artifacts, spec).await;

    runner
        .forget_repository(&RepoRef::new("github", "acme/shop.js"))
        .await
        .unwrap();

    assert!(
        fx.dir
            .path()
            .join("runner/cache/github/acme/shop.git")
            .exists()
    );
    assert!(
        !fx.dir
            .path()
            .join("runner/cache/github/acme/shop.js.git")
            .exists()
    );
}

#[tokio::test]
async fn copies_none_of_what_the_repository_s_refs_no_longer_reach() {
    let fx = Fixture::new();
    git(&fx.target, &["checkout", "--quiet", "-b", "gone"]);
    std::fs::write(fx.target.join("secret.txt"), "deleted").unwrap();
    git(&fx.target, &["add", "secret.txt"]);
    git(&fx.target, &["commit", "--quiet", "--message", "secret"]);
    let gone = git(&fx.target, &["rev-parse", "HEAD"]);
    git(&fx.target, &["checkout", "--quiet", "main"]);
    run_to_end(&fx.runner("echo needs_input"), &fx.artifacts, fx.spec("r1")).await;
    git(&fx.target, &["branch", "--quiet", "-D", "gone"]);
    let runner = fx.runner(&format!(
        "git cat-file -e {gone} 2>/dev/null && echo yes > \"$STATE/reached\"; echo needs_input"
    ));

    run_to_end(&runner, &fx.artifacts, fx.spec("r2")).await;

    assert_eq!(fx.read_state("r2", "reached").await, "");
}

#[tokio::test]
async fn records_what_the_run_counts_against() {
    let fx = Fixture::new();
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

/// The files under `dir` that hold `text`.
fn files_holding(dir: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_holding(&path, text));
        } else if std::fs::read(&path).is_ok_and(|bytes| {
            bytes
                .windows(text.len())
                .any(|window| window == text.as_bytes())
        }) {
            found.push(path);
        }
    }
    found
}

#[tokio::test]
async fn gives_the_engine_a_home_of_its_own_and_mise_s_directories() {
    let fx = Fixture::new();
    let runner = fx.runner(
        "echo \"$HOME\" > \"$STATE/home\"; echo \"$MISE_DATA_DIR\" > \"$STATE/mise\"; echo needs_input",
    );

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let home = fx.read_state("r1", "home").await;
    assert!(home.trim_end().ends_with("/r1/home"), "{home}");
    assert_ne!(Some(home.trim_end()), std::env::var("HOME").ok().as_deref());
    assert_ne!(fx.read_state("r1", "mise").await.trim(), "");
}

#[tokio::test]
async fn starts_each_home_as_a_copy_of_the_operator_s_template() {
    let fx = Fixture::new();
    let template = fx.dir.path().join("agent-home");
    std::fs::create_dir_all(template.join(".config")).unwrap();
    std::fs::write(template.join(".config/tool.toml"), "answer = 42\n").unwrap();
    let mut config = fx.config();
    config.home = Some(template);
    let runner = fx.runner_with(
        config,
        "cp \"$HOME/.config/tool.toml\" \"$STATE/tool\"; echo needs_input",
    );

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_state("r1", "tool").await, "answer = 42");
}

#[tokio::test]
async fn sets_the_operator_s_variables_over_its_own() {
    let fx = Fixture::new();
    let mut config = fx.config();
    config.env = vec![
        ("FOURNIL_IMAGE".into(), "custom".into()),
        ("GIT_AUTHOR_NAME".into(), "agent".into()),
    ];
    let runner = fx.runner_with(config, "env > \"$STATE/env\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let env = fx.read_state("r1", "env").await;
    assert!(env.contains("FOURNIL_IMAGE=custom"), "{env}");
    assert!(env.contains("GIT_AUTHOR_NAME=agent"), "{env}");
}

#[tokio::test]
async fn hands_the_engine_its_input_on_standard_input() {
    let fx = Fixture::new();
    let runner = fx.runner("cat > \"$STATE/stdin\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_state("r1", "stdin").await, "the ticket");
}

#[tokio::test]
async fn keeps_the_forge_credential_out_of_the_workspace() {
    let fx = Fixture::new();
    let runner = fx.runner("cat .git/config > \"$STATE/config\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    let config = fx.read_state("r1", "config").await;
    assert!(config.contains("[remote \"origin\"]"), "{config}");
    assert!(!config.contains("forge-token"), "{config}");
}

#[tokio::test]
async fn continues_a_ticket_from_its_branch_on_the_forge() {
    let fx = Fixture::new();
    git(&fx.target, &["checkout", "--quiet", "-b", "fournil/7"]);
    std::fs::write(fx.target.join("wip.txt"), "wip").unwrap();
    git(&fx.target, &["add", "wip.txt"]);
    git(&fx.target, &["commit", "--quiet", "--message", "wip"]);
    let tip = git(&fx.target, &["rev-parse", "HEAD"]);
    git(&fx.target, &["checkout", "--quiet", "main"]);
    let runner = fx.runner(
        "git rev-parse HEAD > \"$STATE/head\"; git branch --show-current > \"$STATE/branch\"; \
         echo needs_input",
    );
    let mut spec = fx.spec("r1");
    spec.workspace.target.checkout = "fournil/7".into();

    run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(fx.read_state("r1", "head").await, tip);
    assert_eq!(fx.read_state("r1", "branch").await, "fournil/7");
}

#[tokio::test]
async fn checks_the_base_commit_out_detached_for_a_reviewer() {
    let fx = Fixture::new();
    let runner = fx.runner(
        "git rev-parse HEAD > \"$STATE/head\"; git branch --show-current > \"$STATE/branch\"; \
         echo needs_input",
    );
    let mut spec = fx.spec("r1");
    spec.role = Role::Reviewer;

    run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(fx.read_state("r1", "head").await, fx.base.0);
    assert_eq!(fx.read_state("r1", "branch").await, "");
}

#[tokio::test]
async fn hands_the_engine_read_only_mirrors_at_their_heads_with_a_catalogue() {
    let fx = Fixture::new();
    let (lib, commits) = forge_repo(fx.dir.path(), "lib", &[("a", "1"), ("b", "2")]);
    let runner = fx.runner(
        "cp \"$MIRRORS/catalogue.json\" \"$STATE/catalogue.json\"; \
         git -C \"$MIRRORS/github/acme/lib.git\" rev-parse main > \"$STATE/head\"; \
         touch \"$MIRRORS/github/new\" 2>/dev/null && echo yes > \"$STATE/writable\"; \
         echo needs_input",
    );
    let mut spec = fx.spec("r1");
    spec.workspace.mirrors = vec![MirrorSpec {
        repo: RepoRef::new("github", "acme/lib"),
        remote: remote(&lib),
        head: commits[0].clone(),
        default_branch: "main".into(),
        description: Some("Shared code".into()),
    }];

    let manifest = run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(fx.read_state("r1", "head").await, commits[0].0);
    assert_eq!(fx.read_state("r1", "writable").await, "");
    let catalogue: serde_json::Value =
        serde_json::from_str(&fx.read_state("r1", "catalogue.json").await).unwrap();
    assert_eq!(
        catalogue,
        serde_json::json!([{
            "repository": "github:acme/lib",
            "path": "github/acme/lib.git",
            "default_branch": "main",
            "head": commits[0].0,
            "description": "Shared code",
        }])
    );
    assert_eq!(
        manifest.mirrors,
        [MirrorHead {
            repo: RepoRef::new("github", "acme/lib"),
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

#[tokio::test]
async fn resumes_a_session_from_its_files_in_the_run_that_held_it() {
    let fx = Fixture::new();

    resume_after(
        &fx,
        SESSION_AND_PLANTED,
        "cp \"$STATE/sessions/s1/t_s1.jsonl\" \"$STATE/seen\"; echo needs_input",
    )
    .await
    .unwrap();

    assert_eq!(fx.read_state("r2", "seen").await, "transcript");
}

#[tokio::test]
async fn leaves_behind_what_the_run_that_held_the_session_planted_in_its_engine_state() {
    let fx = Fixture::new();

    resume_after(
        &fx,
        SESSION_AND_PLANTED,
        "for f in settings.json models.json AGENTS.md extensions; do \
           [ -e \"$STATE/$f\" ] && echo \"$f\"; \
         done > \"$STATE/carried\"; echo needs_input",
    )
    .await
    .unwrap();

    assert_eq!(fx.read_state("r2", "carried").await, "");
}

#[tokio::test]
async fn refuses_to_resume_a_session_whose_run_kept_none_of_its_files() {
    let fx = Fixture::new();

    let result = resume_after(
        &fx,
        "echo session; echo planted > \"$STATE/AGENTS.md\"; echo needs_input",
        COMMIT,
    )
    .await;

    assert!(matches!(result, Err(PortError::NotFound(_))), "{result:?}");
}

#[tokio::test]
async fn refuses_to_resume_a_session_no_run_holds() {
    let fx = Fixture::new();
    let runner = fx.runner(COMMIT);
    let mut spec = fx.spec("r1");
    spec.resume = Some(SessionId("s0".into()));

    let result = runner.start(spec).await;

    assert!(matches!(result, Err(PortError::NotFound(_))));
}

#[tokio::test]
async fn refuses_to_resume_a_session_a_run_of_another_workspace_holds() {
    let fx = Fixture::new();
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

#[tokio::test]
async fn refuses_a_run_whose_repository_cannot_be_fetched() {
    let fx = Fixture::new();
    let runner = fx.runner(COMMIT);
    let mut spec = fx.spec("r1");
    spec.workspace.target.remote = remote(&fx.dir.path().join("nowhere"));

    let result = runner.start(spec).await;

    assert!(matches!(result, Err(PortError::Transient(_))));
    assert_eq!(runner.list_active().await.unwrap(), []);
    assert_eq!(
        fx.artifacts.manifest(&RunId("r1".into())).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn removes_the_run_directory_once_the_run_ends() {
    let fx = Fixture::new();
    let runner = fx.runner(COMMIT);

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(!fx.dir.path().join("runner/runs/r1").exists());
}

/// A mise that records how it was called, and gives the tools' environment.
fn fake_mise(dir: &Path) -> PathBuf {
    let mise = dir.join("fake-mise");
    let log = dir.join("mise.log");
    std::fs::write(
        &mise,
        format!(
            "#!/bin/sh\n\
             echo \"$1 $MISE_TRUSTED_CONFIG_PATHS\" >> '{log}'\n\
             [ \"$1\" = env ] && echo '{{\"FROM_MISE\": \"yes\"}}'\n\
             exit 0\n",
            log = log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&mise, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    mise
}

/// A `mise.toml` setting a variable, which the fake mise gives back.
const MISE_ENV: (&str, &str) = ("mise.toml", "[env]\nFROM_MISE = \"yes\"\n");

#[tokio::test]
async fn installs_the_tools_of_the_ticket_repository_for_the_engine() {
    let fx = Fixture::with_files(&[MISE_ENV]);
    let mut config = fx.config();
    config.mise = fake_mise(fx.dir.path());
    let runner = fx.runner_with(
        config,
        "echo \"$FROM_MISE\" > \"$STATE/mise\"; echo \"$MISE_TRUSTED_CONFIG_PATHS\" > \"$STATE/trust\"; echo needs_input",
    );

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_state("r1", "mise").await, "yes");
    let config_paths = fx.read_state("r1", "trust").await;
    assert!(
        config_paths.ends_with("/runs/r1/workspace"),
        "{config_paths}"
    );
    let log = std::fs::read_to_string(fx.dir.path().join("mise.log")).unwrap();
    let calls: Vec<_> = log.lines().map(|l| l.split(' ').next().unwrap()).collect();
    assert_eq!(calls, ["install", "env"]);
    let workspace = log.lines().next().unwrap().split(' ').nth(1).unwrap();
    assert!(workspace.ends_with("/runs/r1/workspace"), "{workspace}");
}

#[tokio::test]
async fn runs_no_mise_and_gives_none_of_its_variables_to_a_spec_check_or_a_reviewer() {
    for role in [Role::SpecCheck, Role::Reviewer] {
        let fx = Fixture::with_files(&[MISE_ENV]);
        let mut config = fx.config();
        config.mise = fake_mise(fx.dir.path());
        let runner = fx.runner_with(config, "env > \"$STATE/env\"; echo needs_input");
        let mut spec = fx.spec("r1");
        spec.role = role;

        run_to_end(&runner, &fx.artifacts, spec).await;

        assert!(
            !fx.dir.path().join("mise.log").exists(),
            "{role:?} ran mise"
        );
        let env = fx.read_state("r1", "env").await;
        let from_mise: Vec<_> = env
            .lines()
            .filter(|l| l.starts_with("MISE_") || l.starts_with("FROM_MISE="))
            .collect();
        assert_eq!(from_mise, [] as [&str; 0], "{role:?}");
    }
}

#[tokio::test]
async fn skips_mise_for_a_repository_without_its_configuration() {
    let fx = Fixture::new();
    let mut config = fx.config();
    config.mise = fake_mise(fx.dir.path());
    let runner = fx.runner_with(config, "echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert!(!fx.dir.path().join("mise.log").exists());
}

/// A broker admitting the run `r1` of ticket 7 in the project `shop`, once.
fn broker_admitting_r1() -> MockBroker {
    let mut broker = MockBroker::new();
    broker
        .expect_open()
        .withf(|grant| {
            grant.workspace == uuid::Uuid::from_u128(1)
                && grant.project == "shop"
                && grant.run == RunId("r1".into())
                && grant.ticket.issue.0 == 7
        })
        .times(1)
        .returning(|_| {
            Box::pin(std::future::ready(Ok(BrokerAccess {
                url: "http://127.0.0.1:4000/mcp".into(),
                token: Secret::new("t"),
                unread: Vec::new(),
            })))
        });
    broker
}

#[tokio::test]
async fn hands_the_engine_the_broker_of_the_project_its_spec_names() {
    let fx = Fixture::new();
    let mut broker = broker_admitting_r1();
    broker.expect_close().return_const(());
    let runner = fx.runner_reaching(
        fx.config(),
        "echo session; echo \"$BROKER\" > \"$STATE/broker\"; echo needs_input",
        broker,
    );
    let mut spec = fx.spec("r1");
    spec.broker_project = Some("shop".into());

    run_to_end(&runner, &fx.artifacts, spec).await;

    assert_eq!(
        fx.read_state("r1", "broker").await,
        "http://127.0.0.1:4000/mcp"
    );
}

#[tokio::test]
async fn revokes_the_run_s_broker_token_when_it_ends() {
    let fx = Fixture::new();
    let mut broker = broker_admitting_r1();
    broker
        .expect_close()
        .withf(|run| *run == RunId("r1".into()))
        .times(1)
        .return_const(());
    let runner = fx.runner_reaching(fx.config(), "echo session; echo needs_input", broker);
    let mut spec = fx.spec("r1");
    spec.broker_project = Some("shop".into());

    run_to_end(&runner, &fx.artifacts, spec).await;
}

#[tokio::test]
async fn opens_no_broker_for_a_run_its_spec_gives_none() {
    let fx = Fixture::new();
    let runner =
        fx.runner("echo session; echo \"[$BROKER]\" > \"$STATE/broker\"; echo needs_input");

    run_to_end(&runner, &fx.artifacts, fx.spec("r1")).await;

    assert_eq!(fx.read_state("r1", "broker").await, "[]");
}
