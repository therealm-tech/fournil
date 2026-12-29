//! `fournil standalone`: every role in one process, the web UI and the runner included, until a
//! signal stops them all.

use std::net::SocketAddr;
use std::path::Path;

use broker::{MessageBroker, RunAccesses};
use domain::config::{BrokerEndpoint, Component, DockerGateway, OperatorConfig};
use engine_pi::Pi;
use gateway::{Gateway, GatewayError, RunLeases, RunMeter};
use runner_local::host::Host;
use runner_local::{HostRunner, LocalRunner};
use store_postgres::accounts::{Accounts, StoreError};
use store_postgres::artifacts::PgArtifactStore;
use store_postgres::credentials::{KeyError, Keyring, OpeningKey};
use store_postgres::{Database, DatabaseError, InstanceLock, LockError};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::feed::Feed;
use crate::forges::{Forges, keyring};
use crate::publishing::{self, PublishingError};
use crate::pulling::{self, PullingError};
use crate::run_keys::{RunKeyError, gateway_key};
use crate::runner::{self, RunnerError};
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
    #[error(transparent)]
    RunKey(#[from] RunKeyError),
    #[error(transparent)]
    Runner(#[from] RunnerError),
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    Lock(#[from] LockError),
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
    #[error(transparent)]
    CredentialKey(#[from] KeyError),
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
    let settings = runner::settings(&config)?;
    let database = Database::connect(&config.database, Component::Scheduler).await?;
    let ui_database = Database::connect(&config.database, Component::Ui).await?;

    // Before the lock: a UI that cannot listen then stops the factory before its first tick, and
    // an instance that waits for its turn answers people meanwhile.
    let web = serve_ui(config.clone(), ui_database.accounts(), ui, &shutdown);
    // Before the instance lock, which an instance can lose with its runs still going: this one would
    // take it and erase their directories.
    let Some(_own) = runner::own_runs(&config.state_dir, &shutdown).await? else {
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
    let meter = RunMeter::new(&database.leases());
    if let Some(kubernetes) = &config.runner.kubernetes {
        let pods = runner::pods(kubernetes, &config.allowed_hosts).await?;
        let service = &kubernetes.gateway;
        let leases = leases_apart(&config, &database, &service.url, &service.public_key_file)?;
        let engine = engine.launched_as(runner_container::paths::PI);
        let runner = HostRunner::with_host(settings, pods, engine, artifacts, meter);
        outcome = Box::pin(started.run(runner, leases)).await;
    } else if let Some(docker) = &config.runner.docker {
        let containers = runner::containers(docker, &config.allowed_hosts, &database).await?;
        let (leases, server) = match &docker.gateway.public_key_file {
            Some(key) => {
                let url = &docker.gateway.url;
                (leases_apart(&config, &database, url, key)?, None)
            }
            None => start_gateway(&config, &database, Some(&docker.gateway)).await?,
        };
        let engine = engine.launched_as(runner_container::paths::PI);
        let runner = HostRunner::with_host(settings, containers, engine, artifacts, meter);
        outcome = Box::pin(started.run(runner, leases)).await;
        stop_gateway(server).await;
    } else {
        let (leases, server) = start_gateway(&config, &database, None).await?;
        let runner = LocalRunner::new(settings, engine, artifacts, meter);
        outcome = Box::pin(started.run(runner, leases)).await;
        stop_gateway(server).await;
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
        runner: HostRunner<Pi, PgArtifactStore, RunMeter, H>,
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
        let held = runs.held_with(run_key.clone());
        let repositories = database.repositories();
        let refusals = scheduling.refusals();
        let hands = Hands {
            asked: runs.sealed_to(run_key.sealing_key().clone()),
            leases,
            accesses,
            runners: true,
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
                stopping_the_others(
                    shutdown,
                    running::serve(&held, &repositories, runner, shutdown)
                ),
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

/// The leases of the runs that reach their model through a `fournil gateway` apart, at `url`,
/// whose public key is at `key`.
fn leases_apart(
    config: &OperatorConfig,
    database: &Database,
    url: &str,
    key: &Path,
) -> Result<RunLeases, StandaloneError> {
    let key = gateway_key(config, key)?;
    info!(url, "the runs reach their model through fournil gateway");
    Ok(RunLeases::new(&database.leases(), key, url))
}

async fn stop_gateway(server: Option<Server>) {
    if let Some(server) = server {
        stop_server("model gateway", server).await;
    }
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

/// The model gateway of the runs fournil's host starts, where the runner's runs reach it, or on a
/// free port of the loopback, and the leases it serves. Its key pair lives as long as this
/// process, as do the runs whose credentials it seals.
async fn start_gateway(
    config: &OperatorConfig,
    database: &Database,
    endpoint: Option<&DockerGateway>,
) -> Result<(RunLeases, Option<Server>), StandaloneError> {
    let gateway_database = Database::connect(&config.database, Component::Gateway).await?;
    let listen = endpoint.and_then(|endpoint| endpoint.listen);
    let listen = listen.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 0)));
    let listener = tokio::net::TcpListener::bind(listen)
        .await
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
    Ok((leases, Some((stop, server))))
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
    use std::fs::File;
    use std::path::PathBuf;
    use std::time::Duration;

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
                "image": "fournil-run:1", "tools_image": "fournil-tools:1",
                "broker": {"url": "http://172.30.0.1:7070"},
                "gateway": {"listen": "172.30.0.1:7080", "url": "http://172.30.0.1:7080"},
            }))
            .unwrap(),
        );

        let started = start_broker(&config, &Database::from_pool(pool)).await;

        assert!(matches!(started, Ok((_, None))));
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
}
