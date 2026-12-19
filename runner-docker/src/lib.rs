//! The host that runs each engine in a container of its own, on one Docker or Podman host: no
//! file of the host, no privilege, bounded resources, and the network the operator filtered.

pub mod container;
mod exec;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use bollard::Docker;
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, ListContainersOptionsBuilder, RemoveContainerOptionsBuilder,
};
use domain::ports::engine::Invocation;
use domain::ports::{PortError, PortResult};
use domain::run::{RunDirs, RunId};
use runner_container::exec::{ExecError, LONG, Shell};
use runner_container::place::{NO_INPUT, strings};
use runner_container::{ContainerPlace, ContainerProcess};
use runner_local::host::{Host, Layout};
use runner_local::{Env, Git, HostRunner};
use tracing::{debug, info, warn};

pub use crate::exec::DockerExec;

/// A runner starting each engine in a container of its own.
pub type DockerRunner<E, A, B> = HostRunner<E, A, B, Containers>;
/// A run's container.
pub type DockerPlace = ContainerPlace<DockerExec, Removal>;
/// The engine, run in its container.
pub type DockerProcess = ContainerProcess<DockerExec>;

/// Where and how the run containers start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainersConfig {
    /// The instance of fournil the containers belong to, which removes those it left.
    pub instance: String,
    /// The network of the run containers, which the operator filters.
    pub network: String,
    /// The image with the engine and the tools every run needs.
    pub image: String,
    /// The OCI runtime of the run containers, a sandboxing one such as gVisor's `runsc`.
    pub runtime: Option<String>,
    /// The most memory a run container may use, its `/tmp` included, in bytes.
    pub memory: u64,
    /// The CPU a run container may use, in billionths of a CPU.
    pub nano_cpus: u64,
    /// The most processes a run container may hold.
    pub pids: u32,
    /// How long a run container may live: it ends past that, whatever fournil does.
    pub deadline: Duration,
    /// What a run must not reach, as hosts and ports, besides the Docker host and the clouds'
    /// metadata endpoints: the database, for one.
    pub forbidden: Vec<(String, u16)>,
}

impl ContainersConfig {
    #[must_use]
    pub fn new(
        instance: impl Into<String>,
        network: impl Into<String>,
        image: impl Into<String>,
    ) -> Self {
        Self {
            instance: instance.into(),
            network: network.into(),
            image: image.into(),
            runtime: None,
            memory: 4 << 30,
            nano_cpus: 2_000_000_000,
            pids: 4096,
            deadline: Duration::from_hours(24),
            forbidden: Vec::new(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ContainersError {
    #[error("cannot reach the Docker Engine API")]
    Api(#[from] bollard::errors::Error),
    #[error("the image {0} is not on the Docker host: pull or build it first")]
    MissingImage(String),
    #[error("the network {0} does not exist: create it, and filter it, first")]
    MissingNetwork(String),
    #[error(
        "the network {0} has IPv6 addresses, which the runs' firewall does not filter: create \
         it IPv4 only"
    )]
    Ipv6Network(String),
    #[error(
        "a run container on the network {network} reaches {reached}, which the network's \
         firewall should keep it from"
    )]
    Leaking { network: String, reached: String },
    #[error("the run container {container} did not start: {reason}")]
    NotStarted { container: String, reason: String },
    #[error("cannot check the run container {container}: {source}")]
    Check {
        container: String,
        #[source]
        source: ExecError,
    },
}

impl From<ContainersError> for PortError {
    fn from(error: ContainersError) -> Self {
        Self::Other(Box::new(error))
    }
}

/// How long a request to the Docker Engine API may take, in seconds.
const API_TIMEOUT: u64 = 120;

/// A client of the Docker Engine API, or of Podman's, at the Unix socket `socket`.
///
/// # Errors
///
/// The socket does not exist.
pub fn client(socket: &Path) -> Result<Docker, ContainersError> {
    Ok(Docker::connect_with_unix(
        &socket.display().to_string(),
        API_TIMEOUT,
        bollard::API_DEFAULT_VERSION,
    )?)
}

/// The well-known ports of the Docker host a run must not reach: SSH and the engine's API.
const HOST_PORTS: [u16; 3] = [22, 2375, 2376];
/// The names Docker and Podman give the host inside a container, when they give it one.
const HOST_NAMES: [&str; 2] = ["host.docker.internal", "host.containers.internal"];
/// The clouds' metadata endpoints.
const METADATA: [&str; 2] = ["169.254.169.254", "168.63.129.16"];
/// The port the peer container of the isolation check listens on, with `git daemon`.
const PEER_PORT: u16 = 9418;
/// How many times a container is removed again after a failure, waiting twice as long each
/// time from a second.
const REMOVE_ATTEMPTS: u32 = 6;

/// What the isolation check probes, each a host and a port: every address of the Docker
/// host, on its own ports and on those of what is `forbidden`, what is `forbidden`, the
/// metadata endpoints and the `peer` container.
fn targets(forbidden: &[(String, u16)], gateways: &[String], peer: &str) -> Vec<(String, String)> {
    let ports: Vec<u16> = HOST_PORTS
        .into_iter()
        .chain(forbidden.iter().map(|(_, port)| *port))
        .collect();
    gateways
        .iter()
        .map(String::as_str)
        .chain(HOST_NAMES)
        .flat_map(|host| ports.iter().map(move |port| (host.to_owned(), *port)))
        .chain(forbidden.iter().cloned())
        .chain(METADATA.map(|ip| (ip.to_owned(), 80)))
        .chain([(peer.to_owned(), PEER_PORT)])
        .map(|(host, port)| (host, port.to_string()))
        .collect()
}

/// Removed, or gone already.
fn gone(removed: Result<(), bollard::errors::Error>) -> Result<(), bollard::errors::Error> {
    match removed {
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404 | 409,
            ..
        }) => Ok(()),
        other => other,
    }
}

async fn remove(docker: &Docker, name: &str) -> Result<(), bollard::errors::Error> {
    let options = RemoveContainerOptionsBuilder::default()
        .force(true)
        .v(true)
        .build();
    gone(docker.remove_container(name, Some(options)).await)
}

/// Removes the container; tries again for a minute when the API fails.
async fn remove_retrying(docker: &Docker, name: &str) {
    for attempt in 0..REMOVE_ATTEMPTS {
        match remove(docker, name).await {
            Ok(()) => {
                debug!(name, "run container removed");
                return;
            }
            Err(error) => warn!(%error, name, attempt, "cannot remove the run container"),
        }
        tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
    }
}

/// Removes a run's container and its volume: when told to, or when dropped first.
pub struct Removal {
    docker: Docker,
    name: String,
    armed: bool,
}

impl Removal {
    fn new(docker: Docker, name: String) -> Self {
        Self {
            docker,
            name,
            armed: true,
        }
    }
}

impl runner_container::Cleanup for Removal {
    async fn delete(mut self) {
        self.armed = false;
        remove_retrying(&self.docker, &self.name).await;
    }
}

impl Drop for Removal {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (docker, name) = (self.docker.clone(), self.name.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { remove_retrying(&docker, &name).await });
        } else {
            warn!(container = %self.name, "cannot remove the run container");
        }
    }
}

fn not_found(error: &bollard::errors::Error) -> bool {
    matches!(
        error,
        bollard::errors::Error::DockerResponseServerError {
            status_code: 404,
            ..
        }
    )
}

/// The containers of the runs.
#[derive(Clone)]
pub struct Containers {
    config: ContainersConfig,
    docker: Docker,
}

impl Containers {
    /// The run containers of `config`'s instance, once two containers started on its network
    /// prove that it keeps a run off the Docker host, the other runs, the clouds' metadata and
    /// what `config` forbids; the containers a previous fournil of the instance left are
    /// removed first.
    ///
    /// # Errors
    ///
    /// The API cannot be reached, the image or the network is missing, the network has IPv6
    /// addresses, or a run container reaches what it must not all the same.
    pub async fn connect(
        docker: Docker,
        config: ContainersConfig,
    ) -> Result<Self, ContainersError> {
        let containers = Self { config, docker };
        containers.check_image().await?;
        let gateways = containers.gateways().await?;
        containers.remove_leftovers().await?;
        Box::pin(containers.check_isolation(&gateways)).await?;
        Ok(containers)
    }

    async fn check_image(&self) -> Result<(), ContainersError> {
        let image = &self.config.image;
        match self
            .docker
            .inspect_image(
                image,
                None::<bollard::query_parameters::InspectImageOptions>,
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(e) if not_found(&e) => Err(ContainersError::MissingImage(image.clone())),
            Err(e) => Err(e.into()),
        }
    }

    /// The gateways of the runs' network: the Docker host's addresses on it.
    async fn gateways(&self) -> Result<Vec<String>, ContainersError> {
        let name = &self.config.network;
        let network = match self.docker.inspect_network(name, None).await {
            Ok(network) => network,
            Err(e) if not_found(&e) => return Err(ContainersError::MissingNetwork(name.clone())),
            Err(e) => return Err(e.into()),
        };
        let subnets = network
            .ipam
            .and_then(|ipam| ipam.config)
            .unwrap_or_default();
        if subnets
            .iter()
            .any(|s| s.subnet.as_deref().is_some_and(|s| s.contains(':')))
        {
            return Err(ContainersError::Ipv6Network(name.clone()));
        }
        Ok(subnets.into_iter().filter_map(|s| s.gateway).collect())
    }

    /// Removes the run containers a previous fournil of the instance left: their runs died
    /// with it.
    async fn remove_leftovers(&self) -> Result<(), ContainersError> {
        let options = ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&container::filters(&self.config.instance))
            .build();
        let leftovers = self.docker.list_containers(Some(options)).await?;
        if !leftovers.is_empty() {
            info!(
                containers = leftovers.len(),
                "removing the runs a previous fournil left"
            );
        }
        for id in leftovers.iter().filter_map(|c| c.id.as_deref()) {
            remove(&self.docker, id).await?;
        }
        Ok(())
    }

    /// Starts two run containers, the second listening, and removes them: fails when the
    /// first reaches the second, the Docker host, a metadata endpoint or what the
    /// configuration forbids.
    async fn check_isolation(&self, gateways: &[String]) -> Result<(), ContainersError> {
        let (probe, probe_removal) =
            Box::pin(self.start(&RunId("isolation-check".to_owned()), BTreeMap::new())).await?;
        let (peer, peer_removal) =
            Box::pin(self.start(&RunId("isolation-peer".to_owned()), BTreeMap::new())).await?;
        let check = |shell: &Shell<DockerExec>| {
            let container = shell.container().to_owned();
            move |source| ContainersError::Check { container, source }
        };
        let listening = peer
            .spawn(strings(&[
                "git",
                "daemon",
                "--reuseaddr",
                "--base-path=/tmp",
                &format!("--port={PEER_PORT}"),
            ]))
            .await
            .map_err(check(&peer))?;
        let ready = format!(
            "for _ in $(seq 100); do (exec 3<>/dev/tcp/127.0.0.1/{PEER_PORT}) 2>/dev/null \
             && exit 0; sleep 0.1; done; exit 1"
        );
        peer.run(strings(&["bash", "-c", &ready]), NO_INPUT, None, LONG)
            .await
            .map_err(check(&peer))?;
        let peer_ip = self.address(peer.container()).await?;
        let targets = targets(&self.config.forbidden, gateways, &peer_ip);
        let unreached = runner_container::unreached(&probe, "", &targets)
            .await
            .map_err(check(&probe))?;
        drop(listening);
        runner_container::Cleanup::delete(probe_removal).await;
        runner_container::Cleanup::delete(peer_removal).await;
        unreached.map_err(|reached| ContainersError::Leaking {
            network: self.config.network.clone(),
            reached,
        })?;
        info!(network = %self.config.network, "the run containers are isolated");
        Ok(())
    }

    /// The address of the container `name` on the runs' network.
    async fn address(&self, name: &str) -> Result<String, ContainersError> {
        let inspected = self.docker.inspect_container(name, None).await?;
        inspected
            .network_settings
            .and_then(|s| s.networks)
            .and_then(|mut networks| networks.remove(&self.config.network))
            .and_then(|endpoint| endpoint.ip_address)
            .filter(|ip| !ip.is_empty())
            .ok_or_else(|| ContainersError::NotStarted {
                container: name.to_owned(),
                reason: format!("no address on the network {}", self.config.network),
            })
    }

    /// Creates the run's container with `env` and starts it. The guard returned removes it, as
    /// does dropping it.
    async fn start(
        &self,
        run: &RunId,
        env: BTreeMap<String, String>,
    ) -> Result<(Shell<DockerExec>, Removal), ContainersError> {
        let name = container::name(&self.config.instance, run);
        // Armed before anything exists, should the run end, or this be dropped, on the way.
        let removal = Removal::new(self.docker.clone(), name.clone());
        let options = CreateContainerOptionsBuilder::default().name(&name).build();
        self.docker
            .create_container(Some(options), container::container(run, &self.config, &env))
            .await?;
        self.docker.start_container(&name, None).await?;
        let state = self
            .docker
            .inspect_container(&name, None)
            .await?
            .state
            .unwrap_or_default();
        if state.running != Some(true) {
            return Err(ContainersError::NotStarted {
                container: name,
                reason: state.error.unwrap_or_else(|| "not running".to_owned()),
            });
        }
        debug!(container = %name, "run container started");
        Ok((
            Shell::new(DockerExec::new(self.docker.clone(), name)),
            removal,
        ))
    }
}

impl Host for Containers {
    type Place = DockerPlace;

    fn dirs(&self, layout: &Layout) -> RunDirs {
        runner_container::dirs(layout)
    }

    async fn prepare(
        &self,
        git: &Git,
        layout: &Layout,
        invocation: Invocation,
        env: Env,
    ) -> PortResult<DockerPlace> {
        let name = container::name(&self.config.instance, &layout.run);
        let start = |env| Box::pin(self.start(&layout.run, env));
        runner_container::prepare(&name, git, layout, invocation, env, start)
            .await
            .map_err(|e| PortError::Other(Box::new(e)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(targets: &[(String, String)], host: &str, port: &str) -> bool {
        targets.contains(&(host.to_owned(), port.to_owned()))
    }

    #[test]
    fn probes_the_host_on_the_ports_of_what_is_forbidden() {
        let forbidden = vec![("db.internal".to_owned(), 5432)];

        let targets = targets(&forbidden, &["172.30.0.1".to_owned()], "172.30.0.3");

        assert!(has(&targets, "172.30.0.1", "5432"), "{targets:?}");
        assert!(has(&targets, "db.internal", "5432"), "{targets:?}");
    }

    #[test]
    fn probes_the_docker_api_on_the_host() {
        let targets = targets(&[], &["172.30.0.1".to_owned()], "172.30.0.3");

        assert!(has(&targets, "172.30.0.1", "2375"), "{targets:?}");
        assert!(has(&targets, "host.docker.internal", "2376"), "{targets:?}");
    }

    #[test]
    fn probes_the_metadata_endpoints_and_the_peer() {
        let targets = targets(&[], &[], "172.30.0.3");

        assert!(has(&targets, "169.254.169.254", "80"), "{targets:?}");
        assert!(has(&targets, "172.30.0.3", "9418"), "{targets:?}");
    }
}
