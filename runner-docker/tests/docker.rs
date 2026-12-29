//! Runs against the disposable Docker host `task dind:up` starts: `task test:docker`. Each test
//! starts real runs in containers, whose engine is a shell script probing what the container
//! can see and reach.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use bollard::Docker;
use bollard::models::ContainerCreateBody;
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, InspectContainerOptions, InspectImageOptions,
    ListContainersOptionsBuilder, TagImageOptionsBuilder,
};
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
use runner_docker::{Containers, ContainersConfig, ContainersError, DockerRunner, container};
use runner_local::LocalRunnerConfig;
use sqlx::PgPool;
use store_postgres::artifacts::PgArtifactStore;

const INSTANCE: &str = "fournil-test";
const RUNS: &str = "fournil-runs";
const IMAGE: &str = "fournil-run:dev";
const TOOLS: &str = "fournil-tools:dev";
/// The Docker host on the runs' network, where fournil serves the model gateway and the broker.
const HOST: &str = "172.30.0.1";
const CREDENTIAL: &str = "FOURNIL_TEST_CREDENTIAL";
/// The variable the engine of every test run takes its gateway token from.
const MODEL_KEY: &str = "FOURNIL_TEST_MODEL_KEY";

type TestRunner = DockerRunner<MockEngine, PgArtifactStore, MockModelGateway>;

/// The Docker host at `$FOURNIL_TEST_DOCKER_HOST`, refused unless it holds the networks made
/// for these tests: they create and remove containers.
async fn docker() -> Docker {
    let host = std::env::var("FOURNIL_TEST_DOCKER_HOST")
        .expect("FOURNIL_TEST_DOCKER_HOST names the test Docker host");
    let docker = Docker::connect_with_http(&host, 120, bollard::API_DEFAULT_VERSION).unwrap();
    assert!(
        docker.inspect_network("fournil-leaky", None).await.is_ok(),
        "refusing {host}: not the test Docker host"
    );
    docker
}

/// The address of the container `name` on the network `network`.
async fn address(name: &str, network: &str) -> String {
    docker()
        .await
        .inspect_container(name, None)
        .await
        .unwrap()
        .network_settings
        .and_then(|s| s.networks)
        .and_then(|mut n| n.remove(network))
        .and_then(|e| e.ip_address)
        .unwrap()
}

async fn database() -> (String, u16) {
    (address("database", "bridge").await, 5432)
}

async fn config(network: &str) -> ContainersConfig {
    ContainersConfig {
        forbidden: vec![database().await],
        registries: AllowedHosts(vec!["registry.test".into(), "docker.io".into()]),
        ..ContainersConfig::new(INSTANCE, network, IMAGE, TOOLS)
    }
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
        let mut config = LocalRunnerConfig::new(self.dir.path().join("runner"));
        config.stop_grace = Duration::from_secs(2);
        config.pass_env = vec![CREDENTIAL.to_owned()];
        let containers = Containers::connect(docker().await, self::config(RUNS).await)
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
        DockerRunner::with_host(
            config,
            containers,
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
                    base_url: format!("http://{HOST}:7080/models/anthropic"),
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
                body: "Probe the container.".into(),
            }),
            broker_projects: vec![],
            broker: None,
            tooling: Tooling::Default,
        }
    }

    /// Runs `script` in a run container to its end; returns the run's manifest.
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

    /// Runs `script` in a run container; returns what it wrote to `$STATE/probe`.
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

/// A shell function `reach <host> <port>` printing `open` or `closed`.
const REACH: &str = r#"reach() { timeout 3 bash -c 'exec 3<>"/dev/tcp/$0/$1"' "$1" "$2" 2>/dev/null && echo open || echo closed; }"#;

async fn reach(pool: PgPool, run: &str, host: &str, port: u16) -> String {
    Fixture::new(pool)
        .probe(run, &format!("{REACH}; reach {host} {port}"))
        .await
}

/// The run containers of the test instance, by name.
async fn run_containers() -> Vec<String> {
    let options = ListContainersOptionsBuilder::default()
        .all(true)
        .filters(&container::filters(INSTANCE))
        .build();
    docker()
        .await
        .list_containers(Some(options))
        .await
        .unwrap()
        .into_iter()
        .flat_map(|c| c.names.unwrap_or_default())
        .collect()
}

#[tokio::test]
#[ignore = "needs the test Docker host: task test:docker"]
async fn refuses_a_network_that_lets_runs_reach_the_host() {
    let config = config("fournil-leaky").await;

    let result = Containers::connect(docker().await, config).await;

    assert!(
        matches!(&result, Err(ContainersError::Leaking { reached, .. }) if reached.contains(":2375")),
        "{:?}",
        result.err()
    );
}

#[tokio::test]
#[ignore = "needs the test Docker host: task test:docker"]
async fn refuses_an_image_the_host_does_not_have() {
    let config = ContainersConfig {
        image: "fournil-run:missing".to_owned(),
        ..config(RUNS).await
    };

    let result = Containers::connect(docker().await, config).await;

    assert!(
        matches!(result, Err(ContainersError::MissingImage(_))),
        "{:?}",
        result.err()
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn sees_the_container_of_another_runner_and_leaves_it(pool: PgPool) {
    let fx = Fixture::new(pool);
    let (follower, other) = (fx.runner("sleep 60").await, fx.runner("echo done").await);
    let run = RunId("followed".into());
    follower.start(fx.spec("followed")).await.unwrap();

    let unfollowed = other.unfollowed().await.unwrap();

    assert_eq!(unfollowed, std::slice::from_ref(&run));
    assert_eq!(follower.unfollowed().await.unwrap(), []);
    assert_eq!(run_containers().await.len(), 2);
    follower.cancel(&run).await.unwrap();
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn removes_the_container_of_a_run_another_runner_started(pool: PgPool) {
    let fx = Fixture::new(pool);
    let (dead, other) = (fx.runner("sleep 60").await, fx.runner("echo done").await);
    dead.start(fx.spec("left")).await.unwrap();

    other.discard(&RunId("left".into())).await.unwrap();

    assert_eq!(run_containers().await, [] as [String; 0]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn bundles_the_commits_the_agent_made_in_its_container(pool: PgPool) {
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
#[ignore = "needs the test Docker host: task test:docker"]
async fn removes_the_container_once_the_run_ends(pool: PgPool) {
    let fx = Fixture::new(pool);

    fx.run("cleanup", "echo done").await;

    let left = run_containers().await;
    assert!(left.is_empty(), "containers left: {left:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn runs_as_an_unprivileged_user_with_no_capability(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "user",
            "id -u; awk '/^Cap(Eff|Prm|Bnd)/ { print $2 }' /proc/self/status; \
             grep NoNewPrivs /proc/self/status | awk '{ print $2 }'",
        )
        .await;

    assert_eq!(
        probe,
        "65532\n0000000000000000\n0000000000000000\n0000000000000000\n1"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn cannot_write_to_its_root_filesystem(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "rootfs",
            "touch /usr/planted 2>/dev/null && echo written || echo refused",
        )
        .await;

    assert_eq!(probe, "refused");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn mounts_nothing_but_its_own_directories(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "mounts",
            "awk '$2 ~ /^\\/(fournil|tmp|var\\/run|run)/ { print $2 }' /proc/mounts | sort",
        )
        .await;

    assert_eq!(probe, "/fournil\n/fournil-engine\n/tmp");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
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
#[ignore = "needs the test Docker host: task test:docker"]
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
#[ignore = "needs the test Docker host: task test:docker"]
async fn resolves_names(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe(
            "dns",
            "getent hosts example.com >/dev/null && echo resolved || echo failed",
        )
        .await;

    assert_eq!(probe, "resolved");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn reaches_the_internet(pool: PgPool) {
    let reached = reach(pool, "internet", "example.com", 443).await;

    assert_eq!(reached, "open");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn reaches_the_broker_on_its_port(pool: PgPool) {
    let reached = reach(pool, "broker", HOST, 7070).await;

    assert_eq!(reached, "open");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn reaches_the_model_gateway_on_its_port(pool: PgPool) {
    let reached = reach(pool, "gateway", HOST, 7080).await;

    assert_eq!(reached, "open");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn cannot_reach_the_host_on_another_port(pool: PgPool) {
    let reached = reach(pool, "host-port", HOST, 7071).await;

    assert_eq!(reached, "closed");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn cannot_reach_the_docker_api(pool: PgPool) {
    let reached = reach(pool, "docker-api", HOST, 2375).await;

    assert_eq!(reached, "closed");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn cannot_reach_the_database(pool: PgPool) {
    let (ip, port) = database().await;

    let reached = reach(pool, "database", &ip, port).await;

    assert_eq!(reached, "closed");
}

/// Starts a container of the runs' network that is no run of the test instance, listening on
/// 9418; returns its address.
async fn peer() -> String {
    let docker = docker().await;
    let name = "fournil-test-peer";
    let _ = docker
        .remove_container(
            name,
            Some(
                bollard::query_parameters::RemoveContainerOptionsBuilder::default()
                    .force(true)
                    .build(),
            ),
        )
        .await;
    let body = ContainerCreateBody {
        image: Some(IMAGE.to_owned()),
        cmd: Some(
            [
                "git",
                "daemon",
                "--reuseaddr",
                "--base-path=/tmp",
                "--port=9418",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
        host_config: Some(bollard::models::HostConfig {
            network_mode: Some(RUNS.to_owned()),
            auto_remove: Some(true),
            ..bollard::models::HostConfig::default()
        }),
        ..ContainerCreateBody::default()
    };
    let options = CreateContainerOptionsBuilder::default().name(name).build();
    docker.create_container(Some(options), body).await.unwrap();
    docker.start_container(name, None).await.unwrap();
    address(name, RUNS).await
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn cannot_reach_another_container_of_its_network(pool: PgPool) {
    let ip = peer().await;

    let reached = reach(pool, "peer", &ip, 9418).await;

    assert_eq!(reached, "closed");
}

/// The script of an engine that has its commands run as pi does, each by the relay it takes for
/// its shell: `run '<command>'`.
const RELAY: &str = r#"run() { /usr/local/bin/fournil-tools -c "$1"; }"#;

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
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
#[ignore = "needs the test Docker host: task test:docker"]
async fn keeps_the_tokens_of_the_engine_s_first_process_unreadable(pool: PgPool) {
    let fx = Fixture::new(pool);

    let probe = fx
        .probe("first", "cat /proc/1/environ 2>/dev/null || echo refused")
        .await;

    assert_eq!(probe, "refused");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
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
#[ignore = "needs the test Docker host: task test:docker"]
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
#[ignore = "needs the test Docker host: task test:docker"]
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
    all_removed().await;
}

/// Waits for the containers of a run that did not start, which are removed in the background.
async fn all_removed() {
    let since = Instant::now();
    while !(run_containers().await.is_empty()) {
        assert!(since.elapsed() < Duration::from_secs(60), "still there");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn starts_no_tools_for_a_reviewer(pool: PgPool) {
    let fx = Fixture::with_files(pool, &[("mise.toml", "[tools]\nnosuchtool = \"1\"\n")]);
    let runner = fx.runner("sleep 60").await;
    let mut spec = fx.spec("reviewer");
    spec.role = Role::Reviewer;

    runner.start(spec).await.unwrap();

    let started = run_containers().await.len();
    runner.cancel(&RunId("reviewer".into())).await.unwrap();
    assert_eq!(started, 1);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
async fn runs_the_commands_in_the_image_of_the_repository(pool: PgPool) {
    let fx = Fixture::new(pool);
    let image = own_image().await;
    let runner = fx.runner("sleep 60").await;
    let mut spec = fx.spec("own-image");
    spec.tooling = Tooling::Image(ToolsImage::parse(&image).unwrap());

    runner.start(spec).await.unwrap();

    let inspected = docker()
        .await
        .inspect_container(
            "fournil-test-run-own-image-tools",
            None::<InspectContainerOptions>,
        )
        .await
        .unwrap();
    runner.cancel(&RunId("own-image".into())).await.unwrap();
    assert_eq!(inspected.config.unwrap().image, Some(image));
}

/// The tools image under a name of an allowed registry, pinned by its digest.
async fn own_image() -> String {
    let docker = docker().await;
    let (name, tag) = ("registry.test/acme/tools", "own");
    let options = TagImageOptionsBuilder::default()
        .repo(name)
        .tag(tag)
        .build();
    docker.tag_image(TOOLS, Some(options)).await.unwrap();
    let digest = docker
        .inspect_image(TOOLS, None::<InspectImageOptions>)
        .await
        .unwrap()
        .id
        .unwrap();
    format!("{name}@{digest}")
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
#[ignore = "needs the test Docker host: task test:docker"]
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
#[ignore = "needs the test Docker host: task test:docker"]
async fn pulls_the_image_of_the_repository_the_host_lacks(pool: PgPool) {
    let fx = Fixture::new(pool);
    // It has bash and no git, which the runner tries first.
    let image = "docker.io/library/bash:5.3.20-alpine3.25@sha256:86e6fc84d9b6aee1501da6eeaf3b5c89b7c3dc2b57de12fa4c642d02f8b66fd1";
    let runner = fx.runner("sleep 60").await;
    let mut spec = fx.spec("pulled");
    spec.tooling = Tooling::Image(ToolsImage::parse(image).unwrap());

    let started = runner.start(spec).await;

    assert!(started.is_err());
    let run = RunId("pulled".into());
    let manifest = fx.artifacts.manifest(&run).await.unwrap().unwrap();
    assert!(
        matches!(&manifest.end, Some(RunEnd::ToolsUnavailable { reason }) if reason.contains("git")),
        "{:?}",
        manifest.end
    );
    all_removed().await;
}
