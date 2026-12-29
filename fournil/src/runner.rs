//! `fournil runner`: starts the runs a scheduler asks for in pods or in containers, one replica or
//! several. It opens no provider's credential and no forge connection's: each run comes with a git
//! token, and a gateway and a broker token of its own. What it shares with `fournil standalone` is here too.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::config::{AllowedHosts, Component, DockerConfig, KubernetesConfig, OperatorConfig};
use engine_pi::Pi;
use gateway::RunMeter;
use runner_docker::{Containers, ContainersConfig, ContainersError};
use runner_kubernetes::{Pods, PodsConfig, PodsError};
use runner_local::host::Host;
use runner_local::{HostRunner, LocalRunnerConfig};
use store_postgres::accounts::StoreError;
use store_postgres::credentials::OpeningKey;
use store_postgres::{Database, DatabaseError};
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::feed::SETTLE;
use crate::run_keys::{RunKeyError, runners_key};
use crate::running;

#[derive(Debug, thiserror::Error)]
pub enum RunnerError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    Key(#[from] RunKeyError),
    #[error(
        "`fournil runner` starts the runs in pods or in containers: set `[runner.kubernetes]` or `[runner.docker]`, or run `fournil standalone` to start them on its host"
    )]
    NoHost,
    #[error("cannot prepare the state directory {path}")]
    StateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the runs' home template `{}` is not a directory", .0.display())]
    Home(PathBuf),
    #[error("cannot start the runs in Kubernetes pods")]
    Pods(#[from] PodsError),
    #[error("cannot start the runs in containers")]
    Containers(#[from] ContainersError),
    #[error("cannot read the runs asked for")]
    Runs(#[source] StoreError),
}

/// `fournil runner`: one runner alone, until `shutdown`, then stops its runs, whose sessions are
/// resumed later.
///
/// # Errors
///
/// A database it cannot reach, a key it cannot read, or pods or containers that cannot start, or
/// are not isolated.
pub async fn runner(
    config: &OperatorConfig,
    shutdown: CancellationToken,
) -> Result<(), RunnerError> {
    let key = runners_key(config)?;
    let settings = settings(config)?;
    let database = Database::connect(&config.database, Component::Runner).await?;
    let Some(_own) = own_runs(&config.state_dir, &shutdown).await? else {
        return Ok(());
    };
    if let Some(kubernetes) = &config.runner.kubernetes {
        let pods = pods(kubernetes, &config.allowed_hosts).await?;
        Box::pin(serve(&database, key, settings, pods, &shutdown)).await
    } else if let Some(docker) = &config.runner.docker {
        let containers = containers(docker, &config.allowed_hosts, &database).await?;
        Box::pin(serve(&database, key, settings, containers, &shutdown)).await
    } else {
        Err(RunnerError::NoHost)
    }
}

async fn serve(
    database: &Database,
    key: OpeningKey,
    settings: LocalRunnerConfig,
    host: impl Host,
    shutdown: &CancellationToken,
) -> Result<(), RunnerError> {
    let runner: HostRunner<_, _, _, _> = HostRunner::with_host(
        settings,
        host,
        Pi::new(runner_container::paths::PI),
        database.artifacts(),
        RunMeter::new(&database.leases()),
    );
    runner.discard_left_runs().await;
    let runs = database.runs().held_with(key);
    running::serve(&runs, &database.repositories(), runner, shutdown)
        .await
        .map_err(RunnerError::Runs)
}

/// The pods of the runs.
///
/// # Errors
///
/// A cluster that cannot be reached, or pods that are not isolated.
pub async fn pods(
    kubernetes: &KubernetesConfig,
    registries: &AllowedHosts,
) -> Result<Pods, RunnerError> {
    let client = runner_kubernetes::client()?;
    let pods = Pods::connect(client, pods_config(kubernetes, registries)).await?;
    info!(namespace = %kubernetes.namespace, "starting the runs in pods of their own");
    Ok(pods)
}

/// The containers of the runs, which must not reach `database`.
///
/// # Errors
///
/// A Docker host that cannot be reached, or containers that are not isolated.
pub async fn containers(
    docker: &DockerConfig,
    registries: &AllowedHosts,
    database: &Database,
) -> Result<Containers, RunnerError> {
    let client = runner_docker::client(&docker.socket)?;
    let containers = containers_config(docker, registries, database.address());
    let containers = Containers::connect(client, containers).await?;
    info!(network = %docker.network, "starting the runs in containers of their own");
    Ok(containers)
}

fn state_dir_error(path: &Path) -> impl FnOnce(std::io::Error) -> RunnerError {
    let path = path.to_owned();
    move |source| RunnerError::StateDir { path, source }
}

/// Holds the runner's directory for this process alone, as soon as no other fournil of
/// the machine does; `None` when `shutdown` is cancelled first.
pub async fn own_runs(
    state_dir: &Path,
    shutdown: &CancellationToken,
) -> Result<Option<File>, RunnerError> {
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
            info!(state_dir = %state_dir.display(), "another fournil uses the state directory, waiting for it to stop");
            told = true;
        }
        tokio::select! {
            () = shutdown.cancelled() => return Ok(None),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
    if told {
        // As in `Turn::next`: `fournil standalone` finds the instance lock free too, and nothing else
        // tells it just was.
        tokio::time::sleep(SETTLE).await;
    }
    Ok(Some(file))
}

/// Where and how the run pods start: the operator's `[runner.kubernetes]` section.
fn pods_config(kubernetes: &KubernetesConfig, registries: &AllowedHosts) -> PodsConfig {
    PodsConfig {
        registries: registries.clone(),
        runtime_class: kubernetes.runtime_class.clone(),
        requests: kubernetes.requests.clone(),
        limits: kubernetes.limits.clone(),
        storage: kubernetes.storage.clone(),
        start_timeout: kubernetes.start_timeout,
        deadline: kubernetes.deadline,
        ..PodsConfig::new(
            &kubernetes.namespace,
            &kubernetes.image,
            &kubernetes.tools_image,
        )
    }
}

/// Where and how the run containers start: the operator's `[runner.docker]` section; a run
/// must not reach the database at `database`.
fn containers_config(
    docker: &DockerConfig,
    registries: &AllowedHosts,
    database: Option<(String, u16)>,
) -> ContainersConfig {
    ContainersConfig {
        registries: registries.clone(),
        runtime: docker.runtime.clone(),
        memory: docker.memory,
        nano_cpus: docker.cpus,
        pids: docker.pids,
        deadline: docker.deadline,
        forbidden: database.into_iter().collect(),
        ..ContainersConfig::new(
            &docker.instance,
            &docker.network,
            &docker.image,
            &docker.tools_image,
        )
    }
}

/// The runner's settings: the operator's `[runner]` section and its `[runner.local]`, and where it keeps its runs.
pub fn settings(config: &OperatorConfig) -> Result<LocalRunnerConfig, RunnerError> {
    let runner = &config.runner;
    let local = &runner.local;
    if let Some(home) = &local.home
        && !home.is_dir()
    {
        return Err(RunnerError::Home(home.clone()));
    }
    Ok(LocalRunnerConfig {
        git: local.git.clone(),
        pass_env: config.engines.pi.pass_env.clone(),
        home: local.home.clone(),
        env: runner.env.clone().into_iter().collect(),
        identity: runner.identity.clone(),
        stop_grace: runner.stop_grace,
        ..LocalRunnerConfig::new(config.state_dir.join("runner"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    /// The directory of a run in `state_dir`.
    fn run_going(state_dir: &Path) {
        std::fs::create_dir_all(state_dir.join("runner/runs/going")).unwrap();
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

    #[test]
    fn refuses_a_home_template_that_is_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = testing::parse(&testing::minimal_config(dir.path(), "unused"));
        config.runner.local.home = Some(dir.path().join("missing"));

        let runner = settings(&config);

        assert!(matches!(runner, Err(RunnerError::Home(_))), "{runner:?}");
    }
}
