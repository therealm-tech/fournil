//! Runs against the disposable cluster `task cluster:up` creates, as the service account
//! fournil runs as: `task test:kubernetes`. Each test starts real runs in pods, whose engine is
//! a shell script probing what the pod can see and reach.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use domain::config::AllowedHosts;
use domain::outcome::{AuthorOutcome, Outcome, Role};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::engine::{EngineEvent, Invocation, MockEngine, MockStreamReader};
use domain::ports::gateway::{GatewayAccess, Metered, MockModelGateway};
use domain::ports::runner::Runner;
use domain::repo::RepoRef;
use domain::run::{
    Charge, CommitId, GitRemote, LeasedModel, Manifest, Model, ModelApi, RunEnd, RunId, RunInput,
    RunSpec, SessionId, TargetSpec, TicketText, Usd, WorkspaceSpec,
};
use domain::secret::Secret;
use domain::ticket::{IssueNumber, TicketId};
use domain::tools::{Tooling, ToolsImage};
use k8s_openapi::api::core::v1::{Node, Pod, Secret as KubeSecret};
use kube::api::{AttachParams, ListParams};
use kube::{Api, Client};
use runner_kubernetes::{KubernetesRunner, Pods, PodsConfig, PodsError, pod};
use runner_local::LocalRunnerConfig;
use sqlx::PgPool;
use store_postgres::artifacts::PgArtifactStore;
use tokio::io::AsyncReadExt;

const RUNS: &str = "fournil-runs";
const SERVICE_ACCOUNT: &str = "system:serviceaccount:fournil:fournil-runner";
const BROKER: &str = "fournil-broker.fournil.svc.cluster.local";
const GATEWAY: &str = "fournil-gateway.fournil.svc.cluster.local";
const CREDENTIAL: &str = "FOURNIL_TEST_CREDENTIAL";
/// The variable the engine of every test run takes its gateway token from.
const MODEL_KEY: &str = "FOURNIL_TEST_MODEL_KEY";

type TestRunner = KubernetesRunner<MockEngine, PgArtifactStore, MockModelGateway>;

/// The current context of `$FOURNIL_TEST_KUBECONFIG`, refused unless it is a k3d cluster made
/// for these tests: they create and delete pods.
async fn cluster(impersonate: bool) -> Client {
    let path = std::env::var("FOURNIL_TEST_KUBECONFIG")
        .expect("FOURNIL_TEST_KUBECONFIG names the test cluster's kubeconfig");
    let kubeconfig = kube::config::Kubeconfig::read_from(&path).unwrap();
    let context = kubeconfig.current_context.clone().unwrap_or_default();
    assert!(
        context.starts_with("k3d-fournil"),
        "refusing the context `{context}`: not a test cluster"
    );
    let mut config = kube::Config::from_custom_kubeconfig(
        kubeconfig,
        &kube::config::KubeConfigOptions::default(),
    )
    .await
    .unwrap();
    if impersonate {
        config.auth_info.impersonate = Some(SERVICE_ACCOUNT.to_owned());
    }
    Client::try_from(config).unwrap()
}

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

/// The engine's output: `done` once the author is done, nothing else.
fn read_line(line: &str) -> Option<EngineEvent> {
    (line == "done").then(|| EngineEvent::Finished {
        outcome: Outcome::Author(AuthorOutcome::Done {
            summary: "Probed.".into(),
        }),
        session: SessionId("s1".into()),
    })
}

/// An engine that runs `script` with `sh`, `$STATE` its state directory.
fn engine(script: &str) -> MockEngine {
    let script = script.to_owned();
    let mut engine = MockEngine::new();
    engine
        .expect_invocation()
        .returning(move |spec, dirs| Invocation {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.clone()],
            env: vec![("STATE".into(), dirs.engine_state.display().to_string())],
            secret_env: vec![(MODEL_KEY.into(), spec.model.gateway.token.clone())],
            stdin: Some("the ticket".into()),
            files: Vec::new(),
        });
    engine
        .expect_holds_session()
        .returning(|path, _| path == Path::new(PROBE));
    engine.expect_reader().returning(|_| {
        let mut reader = MockStreamReader::new();
        reader
            .expect_read_line()
            .returning(|line| Ok(read_line(line)));
        reader
    });
    engine
}

/// The file of the engine's state its session is, which the store keeps.
const PROBE: &str = "probe";

struct Fixture {
    dir: tempfile::TempDir,
    target: PathBuf,
    base: CommitId,
    artifacts: PgArtifactStore,
}

impl Fixture {
    fn new(pool: PgPool) -> Self {
        Self::with_files(pool, &[])
    }

    /// A ticket whose repository holds `files` as well.
    fn with_files(pool: PgPool, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("forge/shop");
        std::fs::create_dir_all(&target).unwrap();
        git(&target, &["init", "--quiet", "--initial-branch=main"]);
        for (path, content) in [("README.md", "shop\n")].iter().chain(files) {
            std::fs::write(target.join(path), content).unwrap();
        }
        git(&target, &["add", "."]);
        git(&target, &["commit", "--quiet", "--message", "README.md"]);
        let base = CommitId(git(&target, &["rev-parse", "HEAD"]));
        let artifacts = PgArtifactStore::new(pool);
        Self {
            dir,
            target,
            base,
            artifacts,
        }
    }

    async fn runner(&self, script: &str) -> TestRunner {
        self.runner_starting_within(script, Duration::from_mins(5))
            .await
    }

    async fn runner_starting_within(&self, script: &str, start_timeout: Duration) -> TestRunner {
        let mut config = LocalRunnerConfig::new(self.dir.path().join("runner"));
        config.stop_grace = Duration::from_secs(2);
        config.pass_env = vec![CREDENTIAL.to_owned()];
        let pods = Pods::connect(
            cluster(true).await,
            PodsConfig {
                registries: AllowedHosts(vec!["docker.io".into(), "192.0.2.1".into()]),
                start_timeout,
                ..PodsConfig::new(RUNS, "fournil-run:dev", "fournil-tools:dev")
            },
        )
        .await
        .unwrap();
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
        KubernetesRunner::with_host(
            config,
            pods,
            engine(script),
            self.artifacts.clone(),
            gateway,
        )
    }

    fn spec(&self, run: &str) -> RunSpec {
        RunSpec {
            run: RunId(run.into()),
            ticket: TicketId {
                repo: RepoRef::new("github.com", "acme/shop"),
                issue: IssueNumber(7),
            },
            role: Role::Author,
            model: LeasedModel {
                id: Model("claude-opus-5-5".into()),
                api: ModelApi::Anthropic,
                prices: Some(domain::run::Prices::flat(5.0, 25.0)),
                gateway: GatewayAccess {
                    base_url: format!("http://{GATEWAY}:7080/models/anthropic"),
                    token: Secret::new("a-gateway-token"),
                },
            },
            budget: Some(Usd(5.0)),
            charge: Charge {
                workspace: uuid::Uuid::nil(),
                profile: None,
                budget: None,
            },
            resume: None,
            workspace: WorkspaceSpec {
                target: TargetSpec {
                    repo: RepoRef::new("github.com", "acme/shop"),
                    remote: GitRemote {
                        url: self.target.display().to_string(),
                        username: "x-access-token".into(),
                        token: Secret::new("forge-token"),
                    },
                    base: self.base.clone(),
                    checkout: self.base.0.clone(),
                },
                mirrors: Vec::new(),
            },
            input: RunInput::Ticket(TicketText {
                title: "Probe".into(),
                body: "Probe the pod.".into(),
            }),
            broker_projects: vec![],
            broker: None,
            tooling: Tooling::Default,
        }
    }

    /// Runs `script` in a run pod to its end; returns the run's manifest.
    async fn run(&self, run: &str, script: &str) -> Manifest {
        let runner = self.runner(script).await;
        let id = RunId(run.into());
        runner.start(self.spec(run)).await.unwrap();
        tokio::time::timeout(Duration::from_mins(3), async {
            while runner.active().contains(&id) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("the run never ended");
        self.artifacts.manifest(&id).await.unwrap().unwrap()
    }

    /// Runs `script` in a run pod; returns what it wrote to `$STATE/probe`.
    async fn probe(&self, run: &str, script: &str) -> String {
        self.run(
            run,
            &format!("{{ {script} ; }} > \"$STATE/{PROBE}\" 2>&1; echo done"),
        )
        .await;
        let probe = self
            .artifacts
            .read_state(&RunId(run.into()), Path::new(PROBE), 0)
            .await
            .unwrap();
        String::from_utf8_lossy(&probe).trim().to_owned()
    }
}

/// A shell function `reach <host> <port>` printing `open` or `closed`, with the image's node.
const REACH: &str = r#"reach() { /opt/fournil/node/bin/node -e '
const s = require("net").connect({host: process.argv[1], port: +process.argv[2], timeout: 3000});
const say = (w) => { console.log(w); process.exit(0); };
s.on("connect", () => say("open")); s.on("timeout", () => say("closed")); s.on("error", () => say("closed"));
' "$1" "$2"; }"#;

async fn reach(pool: PgPool, run: &str, host: &str, port: u16) -> String {
    Fixture::new(pool)
        .probe(run, &format!("{REACH}; reach {host} {port}"))
        .await
}

/// The IP of the pod `name` in `namespace`.
async fn pod_ip(namespace: &str, name: &str) -> String {
    let pods: Api<Pod> = Api::namespaced(cluster(false).await, namespace);
    pods.get(name)
        .await
        .unwrap()
        .status
        .and_then(|s| s.pod_ip)
        .unwrap()
}

#[tokio::test]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn refuses_a_namespace_whose_policy_lets_run_pods_reach_the_node() {
    let config = PodsConfig::new("fournil-leaky", "fournil-run:dev", "fournil-tools:dev");

    let result = Pods::connect(cluster(false).await, config).await;

    assert!(matches!(result, Err(PodsError::Leaking { .. })));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn bundles_the_commits_the_agent_made_in_its_pod(pool: PgPool) {
    let fx = Fixture::new(pool);
    let script = "/usr/local/bin/fournil-tools -c 'echo change > f.txt && git add f.txt && git commit --quiet --message change' \
                  && echo done";

    let manifest = fx.run("bundle", script).await;

    assert!(
        matches!(manifest.end, Some(RunEnd::Finished { .. })),
        "{:?}",
        manifest.end
    );
    assert!(manifest.bundle.is_some_and(|b| b.base == fx.base));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn deletes_the_pod_and_its_secret_once_the_run_ends(pool: PgPool) {
    let fx = Fixture::new(pool);
    fx.run("cleanup", "echo done").await;

    let client = cluster(false).await;
    let selector = ListParams::default().labels(&format!("{}=cleanup", pod::RUN_LABEL));
    let pods = Api::<Pod>::namespaced(client.clone(), RUNS)
        .list_metadata(&selector)
        .await
        .unwrap();
    let secrets = Api::<KubeSecret>::namespaced(client, RUNS)
        .list_metadata(&selector)
        .await
        .unwrap();

    assert!(
        pods.items
            .iter()
            .all(|p| p.metadata.deletion_timestamp.is_some()),
        "{pods:?}"
    );
    let names: Vec<_> = secrets
        .items
        .iter()
        .filter_map(|s| s.metadata.name.as_deref())
        .collect();
    assert!(names.is_empty(), "Secrets left: {names:?}");
}

/// How many containers the pod of `run` has.
async fn containers_of(run: &str) -> usize {
    let pods = Api::<Pod>::namespaced(cluster(false).await, RUNS);
    let pod = pods.get(&format!("fournil-run-{run}")).await.unwrap();
    pod.spec.unwrap().containers.len()
}

/// The Secrets of `run`, and its pods not being deleted.
async fn left_of(run: &str) -> (Vec<String>, Vec<String>) {
    let client = cluster(false).await;
    let selector = ListParams::default().labels(&format!("{}={run}", pod::RUN_LABEL));
    let secrets = Api::<KubeSecret>::namespaced(client.clone(), RUNS)
        .list_metadata(&selector)
        .await
        .unwrap();
    let pods = Api::<Pod>::namespaced(client, RUNS)
        .list_metadata(&selector)
        .await
        .unwrap();
    let secrets = secrets.items.into_iter().filter_map(|s| s.metadata.name);
    let pods = pods.items.into_iter().map(|p| p.metadata);
    (
        secrets.collect(),
        pods.filter(|m| m.deletion_timestamp.is_none())
            .filter_map(|m| m.name)
            .collect(),
    )
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn sees_the_pod_of_another_runner_and_leaves_it(pool: PgPool) {
    let fx = Fixture::new(pool);
    let (follower, other) = (fx.runner("sleep 60").await, fx.runner("echo done").await);
    let run = RunId("followed".into());
    follower.start(fx.spec("followed")).await.unwrap();

    let unfollowed = other.unfollowed().await.unwrap();

    assert!(unfollowed.contains(&run), "{unfollowed:?}");
    assert!(!follower.unfollowed().await.unwrap().contains(&run));
    let (secrets, pods) = left_of("followed").await;
    assert_eq!((secrets.len(), pods.len()), (1, 1));
    follower.cancel(&run).await.unwrap();
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn deletes_the_pod_and_the_secret_of_a_run_another_runner_started(pool: PgPool) {
    let fx = Fixture::new(pool);
    let (dead, other) = (fx.runner("sleep 60").await, fx.runner("echo done").await);
    dead.start(fx.spec("left")).await.unwrap();

    other.discard(&RunId("left".into())).await.unwrap();

    assert_eq!(left_of("left").await, (Vec::new(), Vec::new()));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn mounts_no_service_account_token(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "token",
            "ls /var/run/secrets/kubernetes.io/serviceaccount 2>/dev/null || echo none",
        )
        .await;

    assert_eq!(probe, "none");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn mounts_no_volume_but_its_own_directories(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "mounts",
            "awk '$2 ~ /^\\/(fournil|tmp|var\\/run\\/secrets|run\\/secrets)/ { print $2 }' \
             /proc/mounts | sort",
        )
        .await;

    assert_eq!(probe, "/fournil\n/fournil-engine\n/tmp");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn gives_the_engine_its_credential(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "credential",
            &format!("test -n \"${CREDENTIAL}\" && echo set"),
        )
        .await;

    assert_eq!(probe, "set");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn gives_the_engine_its_gateway_token(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "model-key",
            &format!("test \"${MODEL_KEY}\" = a-gateway-token && echo set"),
        )
        .await;

    assert_eq!(probe, "set");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn resolves_names_through_the_cluster_dns(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "dns",
            "/opt/fournil/node/bin/node -e \
             'require(\"dns\").lookup(\"example.com\", (e) => console.log(e ? \"failed\" : \"resolved\"))'",
        )
        .await;

    assert_eq!(probe, "resolved");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn reaches_the_internet(pool: PgPool) {
    let reached = reach(pool, "internet", "example.com", 443).await;

    assert_eq!(reached, "open");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn reaches_the_broker_on_its_port(pool: PgPool) {
    let reached = reach(pool, "broker", BROKER, 7070).await;

    assert_eq!(reached, "open");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn cannot_reach_the_broker_pod_on_another_port(pool: PgPool) {
    let ip = pod_ip("fournil", "broker").await;

    let reached = reach(pool, "broker-port", &ip, 7071).await;

    assert_eq!(reached, "closed");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn cannot_reach_the_kubernetes_api(pool: PgPool) {
    let reached = reach(pool, "api", "kubernetes.default.svc.cluster.local", 443).await;

    assert_eq!(reached, "closed");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn cannot_reach_the_node(pool: PgPool) {
    let nodes: Api<Node> = Api::all(cluster(false).await);
    let node = nodes
        .list(&ListParams::default())
        .await
        .unwrap()
        .items
        .remove(0);
    let ip = node
        .status
        .and_then(|s| s.addresses)
        .unwrap()
        .into_iter()
        .find(|a| a.type_ == "InternalIP")
        .unwrap()
        .address;

    let reached = reach(pool, "node", &ip, 6443).await;

    assert_eq!(reached, "closed");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn cannot_reach_another_pod(pool: PgPool) {
    let ip = pod_ip("default", "outsider").await;

    let reached = reach(pool, "outsider", &ip, 7070).await;

    assert_eq!(reached, "closed");
}

/// Whether the pod `name` in `namespace`, no run pod, reaches `host` on `port`.
async fn reach_from(namespace: &str, name: &str, host: &str, port: u16) -> String {
    let pods: Api<Pod> = Api::namespaced(cluster(false).await, namespace);
    let command = format!("{REACH}; reach {host} {port}");
    let mut attached = pods
        .exec(
            name,
            ["sh", "-c", &command],
            &AttachParams::default().stderr(false),
        )
        .await
        .unwrap();
    let mut reached = String::new();
    attached
        .stdout()
        .unwrap()
        .read_to_string(&mut reached)
        .await
        .unwrap();
    attached.join().await.unwrap();
    reached.trim().to_owned()
}

#[tokio::test]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn keeps_the_broker_out_of_reach_of_other_pods() {
    let reached = reach_from("default", "outsider", BROKER, 7070).await;

    assert_eq!(reached, "closed");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn reaches_the_model_gateway_on_its_port(pool: PgPool) {
    let reached = reach(pool, "gateway", GATEWAY, 7080).await;

    assert_eq!(reached, "open");
}

#[tokio::test]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn keeps_the_model_gateway_out_of_reach_of_other_pods() {
    let reached = reach_from("default", "outsider", GATEWAY, 7080).await;

    assert_eq!(reached, "closed");
}

/// The script of an engine that has its commands run as pi does, each by the relay it takes for
/// its shell: `run '<command>'`.
const RELAY: &str = r#"run() { /usr/local/bin/fournil-tools -c "$1"; }"#;

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn runs_the_commands_apart_from_the_engine_and_its_tokens(pool: PgPool) {
    let fx = Fixture::new(pool);
    // `/proc` shows a process the variables of those of its user, were they in reach.
    let command = format!(
        "cat /proc/[0-9]*/environ | tr \"\\0\" \"\\n\" | grep -cE \"^({MODEL_KEY}|{CREDENTIAL})=\"; \
         cat /proc/[0-9]*/comm | grep -c the-engine; \
         ls -d /fournil-engine 2>/dev/null || echo no engine directory; \
         command -v pi || echo no pi"
    );

    let probe = fx
        .probe(
            "apart",
            &format!(
                "{RELAY}; cp /bin/sleep /tmp/the-engine; /tmp/the-engine 60 & run '{command}'"
            ),
        )
        .await;

    assert_eq!(probe, "0\n0\nno engine directory\nno pi");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn keeps_the_tokens_of_the_engine_s_first_process_unreadable(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe("first", "cat /proc/1/environ 2>/dev/null || echo refused")
        .await;

    assert_eq!(probe, "refused");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn runs_the_commands_in_the_workspace_the_engine_sees(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "workspace",
            &format!("{RELAY}; run 'pwd; id -u; cat README.md; echo written > f.txt'; cat f.txt"),
        )
        .await;

    assert_eq!(probe, "/fournil/workspace\n65532\nshop\nwritten");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn gives_the_commands_what_the_repository_declares_for_mise(pool: PgPool) {
    let fx = Fixture::with_files(pool, &[("mise.toml", "[env]\nFROM_MISE = \"yes\"\n")]);

    let probe = fx
        .probe(
            "mise",
            &format!("{RELAY}; run 'echo command: $FROM_MISE'; echo engine: $FROM_MISE"),
        )
        .await;

    assert_eq!(probe, "command: yes\nengine:");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn ends_a_run_whose_tools_cannot_be_prepared(pool: PgPool) {
    let fx = Fixture::with_files(pool, &[("mise.toml", "[tools]\nnosuchtool = \"1\"\n")]);
    let runner = fx.runner("echo done").await;

    let started = runner.start(fx.spec("unprepared")).await;

    assert!(started.is_err());
    let run = RunId("unprepared".into());
    let manifest = fx.artifacts.manifest(&run).await.unwrap().unwrap();
    assert!(
        matches!(&manifest.end, Some(RunEnd::ToolsUnavailable { reason }) if reason.contains("nosuchtool")),
        "{:?}",
        manifest.end
    );
    all_removed("unprepared").await;
}

/// Waits for what is left of `run`, which did not start: it is removed in the background.
async fn all_removed(run: &str) {
    let since = Instant::now();
    while left_of(run).await != (Vec::new(), Vec::new()) {
        assert!(since.elapsed() < Duration::from_secs(60), "still there");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn starts_no_tools_for_a_reviewer(pool: PgPool) {
    let fx = Fixture::with_files(pool, &[("mise.toml", "[tools]\nnosuchtool = \"1\"\n")]);
    let runner = fx.runner("sleep 60").await;
    let mut spec = fx.spec("reviewer");
    spec.role = Role::Reviewer;

    runner.start(spec).await.unwrap();

    let started = containers_of("reviewer").await;
    runner.cancel(&RunId("reviewer".into())).await.unwrap();
    assert_eq!(started, 1);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn prepares_nothing_of_a_repository_without_tooling(pool: PgPool) {
    let fx = Fixture::with_files(pool, &[("mise.toml", "[tools]\nnosuchtool = \"1\"\n")]);
    let runner = fx.runner("sleep 60").await;
    let mut spec = fx.spec("no-tooling");
    spec.tooling = Tooling::None;

    let started = runner.start(spec).await;

    assert!(started.is_ok(), "{started:?}");
    runner.cancel(&RunId("no-tooling".into())).await.unwrap();
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn runs_the_commands_in_the_image_of_the_repository(pool: PgPool) {
    let fx = Fixture::new(pool);
    // It has bash and no git, which the runner tries first.
    let image = "docker.io/library/bash:5.3.20-alpine3.25@sha256:86e6fc84d9b6aee1501da6eeaf3b5c89b7c3dc2b57de12fa4c642d02f8b66fd1";
    let runner = fx.runner("sleep 60").await;
    let mut spec = fx.spec("own-image");
    spec.tooling = Tooling::Image(ToolsImage::parse(image).unwrap());

    let started = runner.start(spec).await;

    assert!(started.is_err());
    let run = RunId("own-image".into());
    let manifest = fx.artifacts.manifest(&run).await.unwrap().unwrap();
    assert!(
        matches!(&manifest.end, Some(RunEnd::ToolsUnavailable { reason }) if reason.contains("git: command not found")),
        "{:?}",
        manifest.end
    );
    all_removed("own-image").await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test cluster: task test:kubernetes"]
async fn blames_the_tools_for_an_image_that_does_not_come(pool: PgPool) {
    let fx = Fixture::new(pool);
    // Nothing answers at this address, which is reserved for documentation: the pull hangs.
    let image = format!("192.0.2.1/acme/tools@sha256:{}", "0a".repeat(32));
    let runner = fx
        .runner_starting_within("sleep 60", Duration::from_secs(15))
        .await;
    let mut spec = fx.spec("slow-image");
    spec.tooling = Tooling::Image(ToolsImage::parse(&image).unwrap());

    let started = runner.start(spec).await;

    assert!(started.is_err());
    let run = RunId("slow-image".into());
    let manifest = fx.artifacts.manifest(&run).await.unwrap().unwrap();
    assert!(
        matches!(&manifest.end, Some(RunEnd::ToolsUnavailable { reason }) if reason.contains("still pending")),
        "{:?}",
        manifest.end
    );
    all_removed("slow-image").await;
}
