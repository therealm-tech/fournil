//! `fournil run`: builds every component from the operator's configuration, then reconciles
//! the forges on every tick until a signal stops it.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use artifact_store_local::LocalArtifactStore;
use broker::MessageBroker;
use domain::config::OperatorConfig;
use domain::event::Event;
use domain::outcome::Role;
use domain::ports::event_log::EventLog;
use engine_claude_code::ClaudeCode;
use event_log_jsonl::{JsonlEventLog, read_events};
use notifier_webhook::WebhookNotifier;
use publisher::release::ReleaserSettings;
use puller::Puller;
use runner_local::{LocalRunner, LocalRunnerConfig};
use scheduler::{Ports, Scheduler};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::events::Events;
use crate::forges::{Forges, ForgesError};
use crate::ports;

const LOCK_FILE: &str = "fournil.lock";

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("cannot prepare the state directory {path}")]
    StateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("another `fournil run` holds {0}: only one scheduler may be active")]
    AlreadyRunning(PathBuf),
    #[error(transparent)]
    Forges(#[from] ForgesError),
    #[error("cannot open or read the event log")]
    EventLog(#[source] std::io::Error),
    #[error(transparent)]
    Webhooks(#[from] notifier_webhook::LoadError),
    #[error("the runs' home template `{}` is not a directory", .0.display())]
    RunnerHome(PathBuf),
    #[error("cannot serve the broker on the loopback")]
    Broker(#[source] std::io::Error),
}

fn state_dir_error(path: &Path) -> impl FnOnce(std::io::Error) -> RunError {
    let path = path.to_owned();
    move |source| RunError::StateDir { path, source }
}

/// Holds the state directory's lock for as long as it lives: two schedulers would claim the
/// same tickets, since labels have no compare-and-swap.
fn lock(state_dir: &Path) -> Result<File, RunError> {
    let path = state_dir.join(LOCK_FILE);
    let file = File::create(&path).map_err(state_dir_error(&path))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(RunError::AlreadyRunning(path)),
        Err(TryLockError::Error(source)) => Err(RunError::StateDir { path, source }),
    }
}

/// Reconciles until `shutdown` is cancelled, then stops the runs still going: their manifests
/// keep no end, and the next `fournil run` resumes their sessions.
///
/// # Errors
///
/// What keeps fournil from starting: a state directory it cannot lock, a credential it cannot
/// read.
pub async fn run(config: OperatorConfig, shutdown: CancellationToken) -> Result<(), RunError> {
    let state_dir = &config.state_dir;
    std::fs::create_dir_all(state_dir).map_err(state_dir_error(state_dir))?;
    let _lock = lock(state_dir)?;

    let forges = Forges::from_config(&config)?;
    let artifacts_dir = state_dir.join("artifacts");
    let artifacts =
        LocalArtifactStore::new(&artifacts_dir).map_err(state_dir_error(&artifacts_dir))?;
    let log = Events::new(
        JsonlEventLog::in_state_dir(state_dir)
            .await
            .map_err(RunError::EventLog)?,
        WebhookNotifier::load(&config.webhooks, config.forge_directory())?,
    );
    let history =
        read_events(&state_dir.join(JsonlEventLog::FILE_NAME)).map_err(RunError::EventLog)?;
    let (events, broker_server) = start_broker(&config, log, history).await?;
    let runner = LocalRunner::new(
        runner_config(&config)?,
        ClaudeCode::new(&config.engines.claude_code),
        artifacts.clone(),
        events.clone(),
    );
    let publisher = Arc::new(publisher::Publisher::new(
        forges.clone(),
        artifacts.clone(),
        events.clone(),
        state_dir,
    ));
    let mut scheduler = Scheduler::new(
        Ports {
            forge: forges.clone(),
            runner: runner.clone(),
            artifacts,
            events: events.clone(),
            publisher: ports::Publisher(Arc::clone(&publisher)),
            reviewer: ports::Reviewer(reviewer::Reviewer::new(
                Arc::clone(&publisher),
                runner.clone(),
                config.roles.reviewer.clone(),
            )),
            releases: ports::ReleaseCircuit(publisher::release::ReleaseCircuit::new(
                publisher,
                runner.clone(),
                ReleaserSettings {
                    model: config.roles.get(Role::Releaser).model.clone(),
                    budget: config.budgets.per_release,
                },
            )),
        },
        config.clone(),
    );
    let mut puller = Puller::new(forges, events, &config);

    info!(
        state_dir = %state_dir.display(),
        poll_interval = ?config.timing.poll_interval,
        repositories = config.projects.iter().map(|p| p.repositories.len()).sum::<usize>(),
        "reconciling"
    );
    reconcile(config.timing.poll_interval, &shutdown, async || {
        let snapshot = puller.pull(jiff::Timestamp::now()).await;
        scheduler.tick(&snapshot).await;
    })
    .await;
    info!("stopping the runs still going");
    runner.shutdown().await;
    if let Some((stop, server)) = broker_server {
        stop.cancel();
        match server.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "the broker stopped with an error"),
            Err(error) => tracing::warn!(%error, "the broker's task failed"),
        }
    }
    Ok(())
}

/// The runner's settings: the operator's `[runner]` section, and where it keeps its runs.
fn runner_config(config: &OperatorConfig) -> Result<LocalRunnerConfig, RunError> {
    let runner = &config.runner;
    if let Some(home) = &runner.home
        && !home.is_dir()
    {
        return Err(RunError::RunnerHome(home.clone()));
    }
    Ok(LocalRunnerConfig {
        git: runner.git.clone(),
        mise: runner.mise.clone(),
        pass_env: config.engines.claude_code.pass_env.clone(),
        home: runner.home.clone(),
        env: runner.env.clone().into_iter().collect(),
        identity: runner.identity.clone(),
        stop_grace: runner.stop_grace,
        ..LocalRunnerConfig::new(config.state_dir.join("runner"))
    })
}

type BrokerServer = (CancellationToken, JoinHandle<std::io::Result<()>>);

/// The broker every component appends through, so that it sees a ticket let go, and its
/// server on the loopback when a project turns it on.
async fn start_broker<L: EventLog + 'static>(
    config: &OperatorConfig,
    log: L,
    history: Vec<Event>,
) -> Result<(MessageBroker<L>, Option<BrokerServer>), RunError> {
    if !config.projects.iter().any(|p| p.broker) {
        return Ok((MessageBroker::new(log, "", history), None));
    }
    let (listener, url) = broker::bind_loopback().await.map_err(RunError::Broker)?;
    info!(url, "broker listening");
    let broker = MessageBroker::new(log, url, history);
    let stop = CancellationToken::new();
    let server = tokio::spawn(broker::serve(listener, broker.clone(), stop.clone()));
    Ok((broker, Some((stop, server))))
}

/// Ticks at once, then every `interval`. A tick under way when `shutdown` is cancelled runs
/// to its end, and none starts after it.
async fn reconcile<F>(interval: Duration, shutdown: &CancellationToken, mut tick: F)
where
    F: AsyncFnMut(),
{
    while !shutdown.is_cancelled() {
        tracing::debug!("tick");
        tick().await;
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            () = tokio::time::sleep(interval) => {}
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
        info!(signal = name, "stopping after the current tick");
        cancel.cancel();
    });
    stop
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn ticks_at_once_then_every_interval() {
        let shutdown = CancellationToken::new();
        let ticks = AtomicU32::new(0);
        let stop = shutdown.clone();
        let stopper = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(25)).await;
            stop.cancel();
        });

        reconcile(Duration::from_secs(10), &shutdown, async || {
            ticks.fetch_add(1, Ordering::SeqCst);
        })
        .await;

        stopper.await.unwrap();
        assert_eq!(ticks.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn finishes_the_tick_under_way_and_starts_no_other() {
        let shutdown = CancellationToken::new();
        let finished = AtomicU32::new(0);

        reconcile(Duration::from_secs(10), &shutdown, async || {
            shutdown.cancel();
            tokio::time::sleep(Duration::from_secs(5)).await;
            finished.fetch_add(1, Ordering::SeqCst);
        })
        .await;

        assert_eq!(finished.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn refuses_a_second_scheduler_on_the_same_state_directory() {
        let dir = tempfile::tempdir().unwrap();
        let _first = lock(dir.path()).unwrap();

        let second = lock(dir.path());

        assert!(
            matches!(second, Err(RunError::AlreadyRunning(_))),
            "{second:?}"
        );
    }

    #[test]
    fn refuses_a_home_template_that_is_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mut config: OperatorConfig = toml::from_str(&format!(
            "state_dir = {:?}\nprojects = []\nforges = {{}}\n[roles]\nspec_check = {{ model = \"m\" }}\nauthor = {{ model = \"m\" }}\nreviewer = {{ model = \"m\" }}\n[budgets]\nper_ticket = 1.0\n",
            dir.path()
        ))
        .unwrap();
        config.runner.home = Some(dir.path().join("missing"));

        let runner = runner_config(&config);

        assert!(matches!(runner, Err(RunError::RunnerHome(_))), "{runner:?}");
    }

    #[test]
    fn frees_the_state_directory_once_the_scheduler_stops() {
        let dir = tempfile::tempdir().unwrap();
        drop(lock(dir.path()).unwrap());

        let again = lock(dir.path());

        assert!(again.is_ok(), "{again:?}");
    }
}
