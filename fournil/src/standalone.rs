//! `fournil standalone`: every role in one process, the web UI and the runner included, until a
//! signal stops them all.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::Duration;

use broker::{MessageBroker, RunAccesses};
use domain::config::{
    BrokerEndpoint, Component, DockerConfig, Endpoint, KubernetesConfig, OperatorConfig,
};
use engine_pi::Pi;
use gateway::{Gateway, GatewayError, RunLeases};
use runner_docker::{Containers, ContainersConfig, ContainersError};
use runner_kubernetes::{Pods, PodsConfig, PodsError};
use runner_local::host::Host;
use runner_local::{HostRunner, LocalRunner, LocalRunnerConfig};
use store_postgres::accounts::{Accounts, StoreError};
use store_postgres::artifacts::PgArtifactStore;
use store_postgres::credentials::{KeyError, Keyring, OpeningKey, SealingKey};
use store_postgres::{Database, DatabaseError, InstanceLock, LockError};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::feed::{Feed, SETTLE};
use crate::forges::{Forges, keyring};
use crate::publishing::{self, PublishingError};
use crate::pulling::{self, PullingError};
use crate::scheduling::{Hands, Scheduling, SchedulingError, Turn};
use crate::ticking::stopping_the_others;
use crate::{running, web};

#[derive(Debug, thiserror::Error)]
pub enum StandaloneError {
    #[error(transparent)]
    Publishing(#[from] PublishingError),
    #[error(transparent)]
    Pulling(#[from] PullingError),
    #[error(transparent)]
    Scheduling(#[from] SchedulingError),
    #[error("cannot read the runs asked for")]
    Runs(#[source] StoreError),
    #[error(
        "`runner.kubernetes.gateway.public_key_file` holds the key of `[model_providers]`: the gateway would open every stored credential, give it a key pair of its own"
    )]
    SharedKey,
    #[error("cannot prepare the state directory {path}")]
    StateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error("the runs' home template `{}` is not a directory", .0.display())]
    RunnerHome(PathBuf),
    #[error("cannot serve the broker")]
    Broker(#[source] std::io::Error),
    #[error("cannot serve the model gateway")]
    Gateway(#[source] std::io::Error),
    #[error(transparent)]
    GatewayClient(#[from] GatewayError),
    #[error("cannot serve the web UI")]
    Ui(#[source] ui::ServeError),
    #[error("the web UI's task failed")]
    WebTask(#[source] tokio::task::JoinError),
    #[error("cannot start the runs in Kubernetes pods")]
    Pods(#[from] PodsError),
    #[error("cannot start the runs in containers")]
    Containers(#[from] ContainersError),
    #[error(transparent)]
    CredentialKey(#[from] KeyError),
}

fn state_dir_error(path: &Path) -> impl FnOnce(std::io::Error) -> StandaloneError {
    let path = path.to_owned();
    move |source| StandaloneError::StateDir { path, source }
}

/// Serves the web UI at once, and runs every other role once it holds the instance lock, until
/// `shutdown` is cancelled, or until one of them stops on its own. Then it stops the runs still
/// going: their manifests keep no end, and the next `fournil standalone` resumes their sessions.
///
/// # Errors
///
/// What keeps fournil from starting: a database it cannot reach or that is not migrated, a state
/// directory it cannot prepare, a key file it cannot read, a UI that cannot listen,
/// a pi binary that is not found or does not start, a pi that cannot list its models.
pub async fn standalone(
    config: OperatorConfig,
    ui: ui::Args,
    shutdown: CancellationToken,
) -> Result<(), StandaloneError> {
    let keyring = keyring(&config.model_providers)?;
    let scheduling = Scheduling::read(&config, keyring.clone())?;
    let engine = scheduling.engine().clone();
    let settings = runner_config(&config)?;
    let database = Database::connect(&config.database, Component::Scheduler).await?;
    let ui_database = Database::connect(&config.database, Component::Ui).await?;

    // Before the lock: a UI that cannot listen then stops the factory before its first tick, and
    // an instance that waits for its turn answers people meanwhile.
    let web = serve_ui(config.clone(), ui_database.accounts(), ui, &shutdown);
    // Before the instance lock, which an instance can lose with its runs still going: this one would
    // take it and erase their directories.
    let Some(_own) = own_runs(&config.state_dir, &shutdown).await? else {
        return finished(web).await;
    };
    let turn = match Turn::now(&database).await? {
        Some(turn) => Some(turn),
        None => Turn::next(&database, &shutdown).await,
    };
    let Some(Turn { lock, feed }) = turn else {
        return finished(web).await;
    };
    let artifacts = database.artifacts();
    let (accesses, broker_server) = start_broker(&config, &database).await?;
    let started = Started {
        config: &config,
        shutdown: &shutdown,
        lock: &lock,
        feed,
        database: &database,
        web,
        scheduling,
        keyring,
        accesses,
    };
    let outcome;
    if let Some(kubernetes) = &config.runner.kubernetes {
        let client = runner_kubernetes::client()?;
        let pods = Pods::connect(client, pods_config(kubernetes)).await?;
        info!(namespace = %kubernetes.namespace, "starting the runs in pods of their own");
        let service = &kubernetes.gateway;
        let key = gateway_key(&config, &service.public_key_file)?;
        let leases = RunLeases::new(&database.leases(), key, &service.url);
        info!(
            url = kubernetes.gateway.url,
            "the run pods reach their model through fournil gateway"
        );
        let runner = HostRunner::with_host(
            settings,
            pods,
            engine.launched_as(runner_container::paths::PI),
            artifacts,
            leases.clone(),
        );
        outcome = Box::pin(started.run(runner, leases)).await;
    } else if let Some(docker) = &config.runner.docker {
        let client = runner_docker::client(&docker.socket)?;
        let containers = containers_config(docker, database.address());
        let containers = Containers::connect(client, containers).await?;
        info!(network = %docker.network, "starting the runs in containers of their own");
        let (leases, server) = start_gateway(&config, &database, Some(&docker.gateway)).await?;
        let runner = HostRunner::with_host(
            settings,
            containers,
            engine.launched_as(runner_container::paths::PI),
            artifacts,
            leases.clone(),
        );
        outcome = Box::pin(started.run(runner, leases)).await;
        stop_server("model gateway", server).await;
    } else {
        let (leases, server) = start_gateway(&config, &database, None).await?;
        let runner = LocalRunner::new(settings, engine, artifacts, leases.clone());
        outcome = Box::pin(started.run(runner, leases)).await;
        stop_server("model gateway", server).await;
    }
    if let Some(server) = broker_server {
        stop_server("broker", server).await;
    }
    lock.release().await;
    outcome
}

/// What every runner starts beside, once built.
struct Started<'a> {
    config: &'a OperatorConfig,
    shutdown: &'a CancellationToken,
    lock: &'a InstanceLock,
    feed: Feed,
    database: &'a Database,
    web: WebTask,
    scheduling: Scheduling,
    keyring: Option<Keyring>,
    accesses: RunAccesses,
}

impl Started<'_> {
    /// Runs every role beside `runner` until the shutdown, then stops the runs still going.
    async fn run<H: Host>(
        self,
        runner: HostRunner<Pi, PgArtifactStore, RunLeases, H>,
        leases: RunLeases,
    ) -> Result<(), StandaloneError> {
        let Self {
            config,
            shutdown,
            lock,
            feed,
            database,
            web,
            scheduling,
            keyring,
            accesses,
        } = self;
        runner.discard_left_runs().await;
        // The key pair of the runs lives as long as this process, which starts them itself.
        let run_key = OpeningKey::generate();
        let runs = database.runs();
        let refusals = scheduling.refusals();
        let hands = Hands {
            asked: runs.sealed_to(run_key.sealing_key().clone()),
            leases,
            accesses,
            mirrors: Some(runner.clone()),
        };
        // On a pool of its own, which each command holds a connection of while it is done.
        let publisher_database = Database::connect(&config.database, Component::Scheduler).await?;
        // Each role's own: the routes of one never change under another's work.
        let forges = |database: &Database| {
            Forges::new(
                database.clone(),
                keyring.clone(),
                config.allowed_hosts.clone(),
                refusals.clone(),
            )
        };
        let publishing = publishing::serve(
            &publisher_database,
            forges(&publisher_database),
            &config.state_dir,
            shutdown,
        );
        let pulled = forges(database);
        let pulling = pulling::serve(database, pulled.clone(), pulled, config, shutdown);
        // A factory with one of its roles gone is stopped, like one nobody can see.
        let (published, ran, pulled, scheduled) = Box::pin(async {
            tokio::join!(
                stopping_the_others(shutdown, publishing),
                stopping_the_others(shutdown, running::serve(&runs, &run_key, runner, shutdown)),
                stopping_the_others(shutdown, pulling),
                stopping_the_others(
                    shutdown,
                    scheduling.serve(config, database, lock, feed, hands, shutdown)
                ),
            )
        })
        .await;
        finished(web).await?;
        ran.map_err(StandaloneError::Runs)?;
        published?;
        pulled?;
        Ok(scheduled?)
    }
}

/// Holds the runner's directory for this process alone, as soon as no other `fournil standalone` of
/// the machine does; `None` when `shutdown` is cancelled first.
async fn own_runs(
    state_dir: &Path,
    shutdown: &CancellationToken,
) -> Result<Option<File>, StandaloneError> {
    let runner = state_dir.join("runner");
    std::fs::create_dir_all(&runner).map_err(state_dir_error(&runner))?;
    let path = runner.join(".lock");
    let file = File::create(&path).map_err(state_dir_error(&path))?;
    let mut told = false;
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::Error(source)) => return Err(state_dir_error(&path)(source)),
            Err(TryLockError::WouldBlock) => {}
        }
        if !told {
            info!(state_dir = %state_dir.display(), "another fournil standalone uses the state directory, waiting for it to stop");
            told = true;
        }
        tokio::select! {
            () = shutdown.cancelled() => return Ok(None),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
    if told {
        // As in `Turn::next`: the instance lock is free too, and nothing else tells it just was.
        tokio::time::sleep(SETTLE).await;
    }
    Ok(Some(file))
}

type WebTask = JoinHandle<Result<(), ui::ServeError>>;

/// Serves the UI in a task of its own, stopped by `shutdown` like the loop beside it. However
/// it ends, even by a panic, it stops the loop too, so that a UI that cannot listen never
/// leaves a factory nobody can see.
fn serve_ui(
    config: OperatorConfig,
    accounts: Accounts,
    args: ui::Args,
    shutdown: &CancellationToken,
) -> WebTask {
    let stop = shutdown.clone();
    tokio::spawn(async move {
        let _stops_the_loop = stop.clone().drop_guard();
        web::serve(config, accounts, args, stop.cancelled_owned()).await
    })
}

async fn finished(web: WebTask) -> Result<(), StandaloneError> {
    web.await
        .map_err(StandaloneError::WebTask)?
        .map_err(StandaloneError::Ui)
}

/// Where and how the run pods start: the operator's `[runner.kubernetes]` section.
fn pods_config(kubernetes: &KubernetesConfig) -> PodsConfig {
    PodsConfig {
        runtime_class: kubernetes.runtime_class.clone(),
        requests: kubernetes.requests.clone(),
        limits: kubernetes.limits.clone(),
        storage: kubernetes.storage.clone(),
        start_timeout: kubernetes.start_timeout,
        deadline: kubernetes.deadline,
        ..PodsConfig::new(&kubernetes.namespace, &kubernetes.image)
    }
}

/// Where and how the run containers start: the operator's `[runner.docker]` section; a run
/// must not reach the database at `database`.
fn containers_config(docker: &DockerConfig, database: Option<(String, u16)>) -> ContainersConfig {
    ContainersConfig {
        runtime: docker.runtime.clone(),
        memory: docker.memory,
        nano_cpus: docker.cpus,
        pids: docker.pids,
        deadline: docker.deadline,
        forbidden: database.into_iter().collect(),
        ..ContainersConfig::new(&docker.instance, &docker.network, &docker.image)
    }
}

/// The runner's settings: the operator's `[runner]` section and its `[runner.local]`, and where it keeps its runs.
fn runner_config(config: &OperatorConfig) -> Result<LocalRunnerConfig, StandaloneError> {
    let runner = &config.runner;
    let local = &runner.local;
    if let Some(home) = &local.home
        && !home.is_dir()
    {
        return Err(StandaloneError::RunnerHome(home.clone()));
    }
    Ok(LocalRunnerConfig {
        git: local.git.clone(),
        mise: local.mise.clone(),
        pass_env: config.engines.pi.pass_env.clone(),
        home: local.home.clone(),
        env: runner.env.clone().into_iter().collect(),
        identity: runner.identity.clone(),
        stop_grace: runner.stop_grace,
        ..LocalRunnerConfig::new(config.state_dir.join("runner"))
    })
}

type Server = (CancellationToken, JoinHandle<std::io::Result<()>>);

async fn stop_server(name: &str, (stop, server): Server) {
    stop.cancel();
    match server.await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "the {name} stopped with an error"),
        Err(error) => tracing::warn!(%error, "the {name}'s task failed"),
    }
}

/// The public key of `fournil gateway`, at `path`. Sharing the one of the stored credentials
/// would let the gateway open every one of them.
fn gateway_key(config: &OperatorConfig, path: &Path) -> Result<SealingKey, StandaloneError> {
    let key = SealingKey::read(path)?;
    if let Some(stored) = &config.model_providers.public_key_file
        && SealingKey::read(stored)?.to_bytes() == key.to_bytes()
    {
        return Err(StandaloneError::SharedKey);
    }
    Ok(key)
}

/// The model gateway of the runs fournil's host starts, where the runner's runs reach it, or on a
/// free port of the loopback, and the leases it serves. Its key pair lives as long as this
/// process, as do the runs whose credentials it seals.
async fn start_gateway(
    config: &OperatorConfig,
    database: &Database,
    endpoint: Option<&Endpoint>,
) -> Result<(RunLeases, Server), StandaloneError> {
    let gateway_database = Database::connect(&config.database, Component::Gateway).await?;
    let listener = match endpoint {
        Some(endpoint) => tokio::net::TcpListener::bind(endpoint.listen).await,
        None => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await,
    }
    .map_err(StandaloneError::Gateway)?;
    let address = listener.local_addr().map_err(StandaloneError::Gateway)?;
    let url = endpoint.map_or_else(
        || format!("http://{address}"),
        |endpoint| endpoint.url.trim_end_matches('/').to_owned(),
    );
    let key = OpeningKey::generate();
    let leases = RunLeases::new(&database.leases(), key.sealing_key().clone(), &url);
    let gateway = Gateway::new(&gateway_database.leases(), key)?;
    info!(%address, %url, "model gateway listening");
    let stop = CancellationToken::new();
    let server = tokio::spawn(gateway::serve_runs(
        listener,
        gateway,
        stop.clone().cancelled_owned(),
    ));
    Ok((leases, (stop, server)))
}

/// The runs' accesses to the broker, and the replica this process serves: on the loopback, or where
/// the runner's runs reach it. None when `fournil broker` serves them.
async fn start_broker(
    config: &OperatorConfig,
    database: &Database,
) -> Result<(RunAccesses, Option<Server>), StandaloneError> {
    let store = database.broker();
    let (listener, url) = match config.runner.broker() {
        Some(BrokerEndpoint { listen: None, url }) => {
            info!(url, "the runs reach the broker through fournil broker");
            return Ok((RunAccesses::new(store, broker::url(url)), None));
        }
        Some(BrokerEndpoint {
            listen: Some(listen),
            url,
        }) => broker::bind(*listen, url).await,
        None => broker::bind_loopback().await,
    }
    .map_err(StandaloneError::Broker)?;
    info!(url, "broker listening");
    let accesses = RunAccesses::new(store.clone(), url.clone());
    let stop = CancellationToken::new();
    let replica = MessageBroker::new(&store, url);
    let server = tokio::spawn(broker::serve_runs(listener, replica, stop.clone()));
    Ok((accesses, Some((stop, server))))
}

#[cfg(test)]
mod tests {
    use sqlx::PgPool;
    use store_postgres::SchemaError;

    use super::*;
    use crate::testing;

    fn super_admin(dir: &Path) -> domain::config::SuperAdmin {
        let password_file = dir.join("admin.password");
        std::fs::write(&password_file, "correct horse battery staple").unwrap();
        domain::config::SuperAdmin {
            email: "root@acme.example".into(),
            password_file,
        }
    }

    fn ui_args(listen: &str) -> ui::Args {
        ui::Args {
            listen: listen.parse().unwrap(),
            public_url: None,
            session_key_file: None,
            allowed_origins: Vec::new(),
            client_ip_header: None,
        }
    }

    /// `fournil standalone` on `pool` and `state_dir`, stopped after two seconds.
    async fn two_seconds(pool: &PgPool, state_dir: &Path) -> Result<(), StandaloneError> {
        let dir = tempfile::tempdir().unwrap();
        let mut config = testing::parse(&testing::minimal_config(state_dir, "unused"));
        config.database = testing::database_of(pool);
        config.auth.super_admin = Some(super_admin(dir.path()));
        let shutdown = CancellationToken::new();
        let stop = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            shutdown.cancel();
        };
        let run = standalone(config, ui_args("127.0.0.1:0"), shutdown.clone());
        tokio::join!(run, stop).0
    }

    /// The directory of a run in `state_dir`.
    fn run_going(state_dir: &Path) -> PathBuf {
        let run = state_dir.join("runner/runs/going");
        std::fs::create_dir_all(&run).unwrap();
        run
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn erases_no_run_while_another_instance_holds_the_lock(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let run = run_going(dir.path());
        let _other = testing::locked(&pool).await;

        let stopped = two_seconds(&pool, dir.path()).await;

        assert!(stopped.is_ok(), "{stopped:?}");
        assert!(run.exists());
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn erases_no_run_of_an_instance_that_lost_the_lock_on_the_same_state_directory(
        pool: PgPool,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let run = run_going(dir.path());
        let other = File::create(dir.path().join("runner/.lock")).unwrap();
        other.try_lock().unwrap();

        let stopped = two_seconds(&pool, dir.path()).await;

        assert!(stopped.is_ok(), "{stopped:?}");
        assert!(run.exists());
    }

    #[tokio::test]
    async fn lets_the_forges_settle_after_the_instance_that_used_the_state_directory() {
        let dir = tempfile::tempdir().unwrap();
        run_going(dir.path());
        let other = File::create(dir.path().join("runner/.lock")).unwrap();
        other.try_lock().unwrap();
        let shutdown = CancellationToken::new();
        let stopping = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(other);
            tokio::time::Instant::now()
        };

        let (owned, stopped) = tokio::join!(own_runs(dir.path(), &shutdown), stopping);

        assert!(owned.unwrap().is_some());
        assert!(stopped.elapsed() >= SETTLE);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn erases_the_runs_a_killed_instance_left(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let run = run_going(dir.path());

        let stopped = two_seconds(&pool, dir.path()).await;

        assert!(stopped.is_ok(), "{stopped:?}");
        assert!(!run.exists());
    }

    #[sqlx::test(migrations = false)]
    async fn refuses_to_start_on_a_database_fournil_migrate_has_not_brought_up_to_date(
        pool: PgPool,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = testing::parse(&testing::minimal_config(dir.path(), "unused"));
        config.database = testing::database_of(&pool);

        let started = standalone(config, ui_args("127.0.0.1:0"), CancellationToken::new()).await;

        assert!(
            matches!(
                &started,
                Err(StandaloneError::Database(DatabaseError::Schema {
                    source: SchemaError::Behind(_),
                    ..
                }))
            ),
            "{started:?}"
        );
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn serves_no_broker_when_fournil_broker_does(pool: PgPool) {
        let mut config = testing::parse(&testing::minimal_config(Path::new("/unused"), "unused"));
        config.runner.docker = Some(
            serde_json::from_value(serde_json::json!({
                "image": "fournil-run:1",
                "broker": {"url": "http://172.30.0.1:7070"},
                "gateway": {"listen": "172.30.0.1:7080", "url": "http://172.30.0.1:7080"},
            }))
            .unwrap(),
        );

        let started = start_broker(&config, &Database::from_pool(pool)).await;

        assert!(matches!(started, Ok((_, None))));
    }

    #[test]
    fn refuses_a_home_template_that_is_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = testing::parse(&testing::minimal_config(dir.path(), "unused"));
        config.runner.local.home = Some(dir.path().join("missing"));

        let runner = runner_config(&config);

        assert!(
            matches!(runner, Err(StandaloneError::RunnerHome(_))),
            "{runner:?}"
        );
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn serves_the_ui_and_stops_it_with_the_loop_on_shutdown(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = testing::parse(&testing::minimal_config(dir.path(), "unused"));
        config.database = testing::database_of(&pool);
        config.auth.super_admin = Some(super_admin(dir.path()));
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = free.local_addr().unwrap();
        drop(free);
        let shutdown = CancellationToken::new();

        let ask = async {
            let url = format!("http://{address}/api/v1/session");
            let mut answer = None;
            for _ in 0..100 {
                if let Ok(response) = reqwest::get(&url).await {
                    answer = Some(response.status());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            shutdown.cancel();
            answer
        };
        let (stopped, answer) = tokio::join!(
            standalone(config, ui_args(&address.to_string()), shutdown.clone()),
            ask
        );

        assert!(stopped.is_ok(), "{stopped:?}");
        assert_eq!(answer, Some(reqwest::StatusCode::OK));
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn stops_when_the_ui_cannot_listen(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = testing::parse(&testing::minimal_config(dir.path(), "unused"));
        config.database = testing::database_of(&pool);
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = taken.local_addr().unwrap().to_string();

        let stopped = standalone(config, ui_args(&address), CancellationToken::new()).await;

        assert!(
            matches!(stopped, Err(StandaloneError::Ui(_))),
            "{stopped:?}"
        );
    }

    #[test]
    fn refuses_the_stored_credentials_key_as_the_gateway_s() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key.pub");
        let key = OpeningKey::generate();
        std::fs::write(&path, key.sealing_key().to_pem()).unwrap();
        let config: OperatorConfig = serde_json::from_value(serde_json::json!({
            "state_dir": dir.path(),
            "database": {"url": "postgres://fournil@localhost/fournil"},
            "model_providers": {"public_key_file": &path},
        }))
        .unwrap();

        let read = gateway_key(&config, &path);

        assert!(matches!(read, Err(StandaloneError::SharedKey)));
    }
}
