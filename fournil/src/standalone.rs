//! `fournil standalone`: builds every component from the operator's configuration, serves the
//! web UI, then reconciles the forges on every tick until a signal stops them all.

use std::path::{Path, PathBuf};
use std::time::Duration;

use broker::MessageBroker;
use domain::config::{
    AllowedHosts, Component, DockerConfig, Endpoint, KubernetesConfig, OperatorConfig,
};
use domain::observation::Snapshot;
use engine_pi::{BinaryError, CatalogueError, Pi};
use gateway::{Gateway, GatewayError, RunLeases};
use notifier_webhook::WebhookNotifier;
use puller::Puller;
use runner_docker::{Containers, ContainersConfig, ContainersError};
use runner_kubernetes::{Pods, PodsConfig, PodsError};
use runner_local::host::Host;
use runner_local::{HostRunner, LocalRunner, LocalRunnerConfig};
use scheduler::{Ports, Scheduler};
use store_postgres::accounts::{Accounts, StoreError};
use store_postgres::artifacts::PgArtifactStore;
use store_postgres::credentials::{KeyError, Keyring, OpeningKey, SealingKey};
use store_postgres::event_log::PgEventLog;
use store_postgres::runs::SealedRuns;
use store_postgres::wakeups::Wakeups;
use store_postgres::{Database, DatabaseError, Heartbeat, InstanceLock, Lease, LockError};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::connections::ConnectionWatch;
use crate::feed::{Feed, schedule};
use crate::forges::{Forges, keyring};
use crate::listing::{LOOK_EVERY, Listing};
use crate::notifications::Notifications;
use crate::publishing::{self, PublishingError};
use crate::purge::Purger;
use crate::{ports, running, web, workspaces};

/// The shortest time between two passes, when the publisher's reports call for one early.
const EARLIEST: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum StandaloneError {
    #[error(transparent)]
    Publishing(#[from] PublishingError),
    #[error("cannot read the runs asked for")]
    Runs(#[source] StoreError),
    #[error("cannot listen to the publisher's reports")]
    Reports(#[source] StoreError),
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
    #[error("cannot follow the event log")]
    EventLog(#[source] StoreError),
    #[error(transparent)]
    Webhooks(#[from] notifier_webhook::LoadError),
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
    #[error(transparent)]
    Binary(#[from] BinaryError),
    #[error("cannot read the models pi reaches")]
    Prices(#[from] CatalogueError),
    #[error("cannot listen to what the puller keeps")]
    Snapshots(#[source] StoreError),
    #[error("cannot build the client that checks forge credentials")]
    ConnectionCheck(#[source] reqwest::Error),
}

fn state_dir_error(path: &Path) -> impl FnOnce(std::io::Error) -> StandaloneError {
    let path = path.to_owned();
    move |source| StandaloneError::StateDir { path, source }
}

/// Serves the web UI and reconciles until `shutdown` is cancelled, or until the UI stops on
/// its own, then stops the runs still going: their manifests keep no end, and the next
/// `fournil standalone` resumes their sessions. Before each tick, it purges what deleted
/// workspaces left, and reads the workspaces again.
///
/// # Errors
///
/// What keeps fournil from starting: a database it cannot reach or migrate, an instance lock
/// another `fournil standalone` holds, a state directory it cannot prepare, a credential or key file
/// it cannot read, a UI that cannot listen, a pi binary that is not found or does not start, a pi that cannot list its
/// models.
pub async fn standalone(
    config: OperatorConfig,
    ui: ui::Args,
    shutdown: CancellationToken,
) -> Result<(), StandaloneError> {
    let engine = Pi::start(&config.runner.local.pi.program)?.with_prices(&pricing_env(&config))?;
    let keyring = keyring(&config.model_providers)?;
    let database = Database::connect(&config.database, Component::Scheduler).await?;
    let ui_database = Database::connect(&config.database, Component::Ui).await?;
    let lock = database.lock_instance(Heartbeat::default()).await?;
    let state_dir = &config.state_dir;
    std::fs::create_dir_all(state_dir).map_err(state_dir_error(state_dir))?;

    // Before the broker, the gateway and the runner start: a UI that cannot listen then stops
    // the factory before its first tick.
    let web = serve_ui(config.clone(), ui_database.accounts(), ui, &shutdown);
    let events = database.event_log();
    let notifier = start_notifier(&config, events.clone()).await?;
    let (broker, broker_server) = start_broker(&config, events.clone()).await?;
    let settings = runner_config(&config)?;
    let started = Started {
        config: &config,
        shutdown: &shutdown,
        lock: &lock,
        database: &database,
        web,
        keyring,
        connection_check: ui::HttpConnectionCheck::new()
            .map_err(StandaloneError::ConnectionCheck)?,
        engine: engine.clone(),
        artifacts: database.artifacts(),
        events,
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
            started.artifacts.clone(),
            broker,
            leases.clone(),
        );
        outcome = Box::pin(started.reconcile(runner, leases)).await;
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
            started.artifacts.clone(),
            broker,
            leases.clone(),
        );
        outcome = Box::pin(started.reconcile(runner, leases)).await;
        stop_server("model gateway", server).await;
    } else {
        let (leases, server) = start_gateway(&config, &database, None).await?;
        let runner = LocalRunner::new(
            settings,
            engine,
            started.artifacts.clone(),
            broker,
            leases.clone(),
        );
        outcome = Box::pin(started.reconcile(runner, leases)).await;
        stop_server("model gateway", server).await;
    }
    stop_server("broker", broker_server).await;
    stop_server("notifier", notifier).await;
    lock.release().await;
    outcome
}

type RunBroker = MessageBroker<PgEventLog>;

/// What every runner reconciles with, once built.
struct Started<'a> {
    config: &'a OperatorConfig,
    shutdown: &'a CancellationToken,
    lock: &'a InstanceLock,
    database: &'a Database,
    web: WebTask,
    keyring: Option<Keyring>,
    connection_check: ui::HttpConnectionCheck,
    /// The engine as fournil's host runs it, which says which models have a price.
    engine: Pi,
    artifacts: PgArtifactStore,
    events: PgEventLog,
}

impl Started<'_> {
    /// Reconciles with `runner` until the shutdown, then stops the runs still going. Before
    /// each tick, it purges what deleted workspaces left, and reads the workspaces again.
    async fn reconcile<H: Host>(
        self,
        runner: HostRunner<Pi, PgArtifactStore, RunBroker, RunLeases, H>,
        leases: RunLeases,
    ) -> Result<(), StandaloneError> {
        let Self {
            config,
            shutdown,
            lock,
            database,
            web,
            keyring,
            connection_check,
            engine,
            artifacts,
            events,
        } = self;
        runner.discard_left_runs().await;
        let (state_dir, hosts) = (&config.state_dir, &config.allowed_hosts);
        let route =
            |database: &Database| Forges::new(database.clone(), keyring.clone(), hosts.clone());
        // One each: the puller's routes never change under the scheduler's tick.
        let (pulling, forges) = (route(database), route(database));
        let (listing, watch) =
            connection_loops(database, keyring.as_ref(), hosts, connection_check, &events);
        // The key pair of the runs lives as long as this process, which starts them itself.
        let run_key = OpeningKey::generate();
        let runs = database.runs();
        let asked = runs.sealed_to(run_key.sealing_key().clone());
        let guarded = ports::Leased::new(asked.clone(), lock.lease());
        // On a pool of its own, which each command holds a connection of while it is done.
        let publisher_database = Database::connect(&config.database, Component::Scheduler).await?;
        let publishing = route(&publisher_database);
        let commands = database.commands();
        let reports = commands.reported().await;
        let mut reports = reports.map_err(StandaloneError::Reports)?;
        let purger = Purger::new(
            database.purges(),
            guarded.clone(),
            artifacts.clone(),
            runner.clone(),
        );
        let mut scheduler = Scheduler::new(
            Ports {
                forge: forges.clone(),
                runs: guarded,
                artifacts,
                events: events.clone(),
                publisher: ports::Leased::new(commands, lock.lease()),
                workspaces: workspaces::Workspaces::new(
                    database.clone(),
                    forges,
                    keyring.clone(),
                    engine,
                ),
                stuck_alerts: ports::StuckAlerts(database.stuck_alerts()),
                leases: ports::Leased::new(leases, lock.lease()),
            },
            config.clone(),
        );
        let snapshots = database.snapshots();
        let observations = ports::Observations {
            records: database.observations(),
            snapshots: snapshots.clone(),
        };
        let wakeups = snapshots.wakeups().await;
        let mut wakeups = wakeups.map_err(StandaloneError::Snapshots)?;
        // Before the first pass starts, which the first tick would leave out otherwise.
        let mut feed = Feed::start(snapshots, lock.lease()).await;
        let mut puller = Puller::new(pulling.clone(), events, observations, pulling);

        info!(
            state_dir = %state_dir.display(),
            poll_interval = ?config.timing.poll_interval,
            "reconciling"
        );
        let interval = config.timing.poll_interval;
        let lists = keep_listing(&listing, shutdown, lock.lease());
        let pulls = pull(&mut puller, interval, &mut reports, shutdown, lock.lease());
        let ticks = schedule(
            &mut feed,
            &mut wakeups,
            interval,
            shutdown,
            lock.lease(),
            async || {
                give_up_the_others(&asked).await;
                purger.purge(jiff::Timestamp::now()).await;
                watch.watch(jiff::Timestamp::now()).await;
            },
            async |snapshot: &Snapshot| scheduler.tick(snapshot).await,
        );
        let publishing_loop = async {
            // A factory that publishes nothing is stopped, like one nobody can see.
            let _stops_the_loops = shutdown.clone().drop_guard();
            publishing::serve(&publisher_database, publishing, state_dir, shutdown).await
        };
        let running_loop = async {
            let _stops_the_loops = shutdown.clone().drop_guard();
            running::serve(&runs, &run_key, runner, shutdown).await
        };
        let (published, ran, (), (), ()) =
            Box::pin(async { tokio::join!(publishing_loop, running_loop, lists, pulls, ticks) })
                .await;
        finished(web).await?;
        ran.map_err(StandaloneError::Runs)?;
        Ok(published?)
    }
}

/// What asks the forges about the connections themselves: the repositories each reaches, and whether
/// its credential still works.
fn connection_loops(
    database: &Database,
    keyring: Option<&Keyring>,
    hosts: &AllowedHosts,
    check: ui::HttpConnectionCheck,
    events: &PgEventLog,
) -> (
    Listing<ui::HttpConnectionCheck>,
    ConnectionWatch<ui::HttpConnectionCheck, PgEventLog>,
) {
    let listing = Listing::new(
        database.clone(),
        keyring.cloned(),
        hosts.clone(),
        check.clone(),
    );
    let watch = ConnectionWatch::new(
        database.connections(),
        keyring.cloned(),
        hosts.clone(),
        check,
        events.clone(),
    );
    (listing, watch)
}

/// Ends the runs another instance left, at each tick rather than at start-up alone: one may have
/// held the lock while this instance had lost it.
async fn give_up_the_others(asked: &SealedRuns) {
    if let Err(error) = asked.abandon_others().await {
        tracing::warn!(%error, "cannot give up the runs another fournil left");
    }
}

/// Lists what the forge connections reach, beside the ticks: a slow forge delays neither.
async fn keep_listing(
    listing: &Listing<ui::HttpConnectionCheck>,
    shutdown: &CancellationToken,
    mut lease: Lease,
) {
    reconcile(
        shutdown,
        &mut lease,
        async || {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => {}
                () = listing.pass() => {}
            }
        },
        async || tokio::time::sleep(LOOK_EVERY).await,
    )
    .await;
}

/// Reads the forges at once, then `interval` after each pass, or as soon as a ticket waits for it
/// to go on from what the publisher did, until `shutdown` is cancelled.
async fn pull(
    puller: &mut Puller<Forges, PgEventLog, ports::Observations, Forges>,
    interval: Duration,
    reports: &mut Wakeups,
    shutdown: &CancellationToken,
    mut lease: Lease,
) {
    reconcile(
        shutdown,
        &mut lease,
        async || {
            let Some(pass) = puller.pass().await else {
                return;
            };
            tokio::select! {
                biased;
                () = shutdown.cancelled() => {}
                () = puller.keep(&pass) => {}
            }
        },
        async || {
            let earliest = interval.min(EARLIEST);
            tokio::time::sleep(earliest).await;
            let reported = async { while !reports.wait().await {} };
            if tokio::time::timeout(interval.saturating_sub(earliest), reported)
                .await
                .is_ok()
            {
                tracing::debug!("the publisher reported, reading the forges early");
            }
        },
    )
    .await;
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

/// What pi gets to list the prices of its Anthropic models: where to find node, and a
/// placeholder key, which reaches the whole catalogue as `PI_OFFLINE` keeps pi from calling
/// anything.
pub fn pricing_env(config: &OperatorConfig) -> Vec<(String, String)> {
    let mut env = vec![("PATH".to_owned(), std::env::var("PATH").unwrap_or_default())];
    env.extend(config.runner.env.clone());
    env.push(("ANTHROPIC_API_KEY".to_owned(), "placeholder".to_owned()));
    env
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

/// Notifies what `log` gains, in a task of its own: a slow webhook holds back no append.
async fn start_notifier(
    config: &OperatorConfig,
    log: PgEventLog,
) -> Result<Server, StandaloneError> {
    let notifier = WebhookNotifier::load(&config.webhooks)?;
    let notifications = Notifications::new(log, notifier)
        .await
        .map_err(StandaloneError::EventLog)?;
    let stop = CancellationToken::new();
    let running = notifications.run(stop.clone());
    let task = tokio::spawn(async {
        running.await;
        Ok(())
    });
    Ok((stop, task))
}

/// The broker and its server, on the loopback or where the runner's runs reach it.
async fn start_broker(
    config: &OperatorConfig,
    log: PgEventLog,
) -> Result<(RunBroker, Server), StandaloneError> {
    let (listener, url) = match config.runner.broker() {
        Some(endpoint) => broker::bind(endpoint.listen, &endpoint.url).await,
        None => broker::bind_loopback().await,
    }
    .map_err(StandaloneError::Broker)?;
    info!(url, "broker listening");
    let broker = MessageBroker::new(log, url);
    let stop = CancellationToken::new();
    let server = tokio::spawn(broker::serve(listener, broker.clone(), stop.clone()));
    Ok((broker, (stop, server)))
}

/// Ticks at once, then after each `pause`, while `lease` holds the instance lock: a tick waits
/// for it. A tick under way when `shutdown` is cancelled runs to its end, and none starts after
/// it.
pub async fn reconcile(
    shutdown: &CancellationToken,
    lease: &mut Lease,
    mut tick: impl AsyncFnMut(),
    mut pause: impl AsyncFnMut(),
) {
    while !shutdown.is_cancelled() {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            () = lease.held() => {}
        }
        tracing::debug!("tick");
        tick().await;
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            () = pause() => {}
        }
    }
}

/// A token cancelled on the first `SIGTERM` or `SIGINT`.
///
/// # Panics
///
/// When the signal handlers cannot be installed, which only happens outside a Tokio runtime.
pub fn stop_on_signal() -> CancellationToken {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt()).expect("SIGINT handler");
    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    tokio::spawn(async move {
        let name = tokio::select! {
            _ = interrupt.recv() => "SIGINT",
            _ = terminate.recv() => "SIGTERM",
        };
        info!(signal = name, "received a signal, stopping");
        cancel.cancel();
    });
    stop
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use sqlx::PgPool;
    use store_postgres::SchemaError;
    use tokio::sync::watch;

    use super::*;
    use crate::testing;

    fn lease(held: bool) -> (watch::Sender<bool>, Lease) {
        let (sender, receiver) = watch::channel(held);
        (sender, Lease::from(receiver))
    }

    fn stop_after(shutdown: &CancellationToken, after: Duration) -> JoinHandle<()> {
        let stop = shutdown.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            stop.cancel();
        })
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

    async fn ten_seconds() {
        tokio::time::sleep(Duration::from_secs(10)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn ticks_at_once_then_every_interval() {
        let shutdown = CancellationToken::new();
        let ticks = AtomicU32::new(0);
        let (_held, mut lease) = lease(true);
        let stopper = stop_after(&shutdown, Duration::from_secs(25));

        reconcile(
            &shutdown,
            &mut lease,
            async || {
                ticks.fetch_add(1, Ordering::SeqCst);
            },
            ten_seconds,
        )
        .await;

        stopper.await.unwrap();
        assert_eq!(ticks.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn finishes_the_tick_under_way_and_starts_no_other() {
        let shutdown = CancellationToken::new();
        let finished = AtomicU32::new(0);
        let (_held, mut lease) = lease(true);

        reconcile(
            &shutdown,
            &mut lease,
            async || {
                shutdown.cancel();
                tokio::time::sleep(Duration::from_secs(5)).await;
                finished.fetch_add(1, Ordering::SeqCst);
            },
            ten_seconds,
        )
        .await;

        assert_eq!(finished.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn ticks_only_once_the_lock_is_held_again() {
        let shutdown = CancellationToken::new();
        let ticked_at = std::sync::Mutex::new(Vec::new());
        let start = tokio::time::Instant::now();
        let (held, mut lease) = lease(false);
        let regained = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(25)).await;
            held.send_replace(true);
            held
        });
        let stopper = stop_after(&shutdown, Duration::from_secs(30));

        reconcile(
            &shutdown,
            &mut lease,
            async || {
                ticked_at.lock().unwrap().push(start.elapsed());
            },
            ten_seconds,
        )
        .await;

        stopper.await.unwrap();
        regained.await.unwrap();
        assert_eq!(*ticked_at.lock().unwrap(), [Duration::from_secs(25)]);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn refuses_to_start_while_another_instance_holds_the_database(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = testing::parse(&testing::minimal_config(dir.path(), "unused"));
        config.database = testing::database_of(&pool);
        let _other = Database::from_pool(pool)
            .lock_instance(Heartbeat::default())
            .await
            .unwrap();

        let started = standalone(config, ui_args("127.0.0.1:0"), CancellationToken::new()).await;

        assert!(
            matches!(started, Err(StandaloneError::Lock(LockError::Held))),
            "{started:?}"
        );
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
        let password_file = dir.path().join("admin.password");
        std::fs::write(&password_file, "correct horse battery staple").unwrap();
        let mut config = testing::parse(&testing::minimal_config(dir.path(), "unused"));
        config.database = testing::database_of(&pool);
        config.auth.super_admin = Some(domain::config::SuperAdmin {
            email: "root@acme.example".into(),
            password_file,
        });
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
