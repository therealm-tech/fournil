//! The host that runs each engine in a container of its own, on one Docker or Podman host: no
//! file of the host, no privilege, bounded resources, and the network the operator filtered.

pub mod container;
mod exec;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bollard::Docker;
use bollard::models::ContainerCreateBody;
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, CreateImageOptionsBuilder, ListContainersOptionsBuilder,
    ListVolumesOptionsBuilder, RemoveContainerOptionsBuilder, RemoveVolumeOptions,
};
use domain::config::AllowedHosts;
use domain::ports::engine::Invocation;
use domain::ports::{PortError, PortResult};
use domain::run::{RunDirs, RunId};
use domain::tools::{Tooling, ToolsImage};
use futures_util::TryStreamExt;
use jiff::Timestamp;
use runner_container::exec::{ExecError, LONG, Shell};
use runner_container::place::{NO_INPUT, strings};
use runner_container::{ContainerPlace, ContainerProcess, Shells, Variables};
use runner_local::host::{Host, Layout, PrepareError, RunEnv};
use runner_local::{Git, HostRunner};
use tokio::net::TcpListener;
use tokio::task::AbortHandle;
use tracing::{debug, info, warn};
use uuid::Uuid;

pub use crate::exec::DockerExec;

/// A runner starting each engine in a container of its own.
pub type DockerRunner<E, A, G> = HostRunner<E, A, G, Containers>;
/// A run's container.
pub type DockerPlace = ContainerPlace<DockerExec, Removal>;
/// The engine, run in its container.
pub type DockerProcess = ContainerProcess<DockerExec>;

/// Where and how the run containers start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainersConfig {
    /// The instance of fournil the containers belong to, whose runners remove those left there.
    pub instance: String,
    /// The network of the run containers, which the operator filters.
    pub network: String,
    /// The image with the engine.
    pub image: String,
    /// The image the agents' commands run in, unless their repository has its own.
    pub tools_image: String,
    /// The registries a repository's own image may come from.
    pub registries: AllowedHosts,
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
        tools_image: impl Into<String>,
    ) -> Self {
        Self {
            instance: instance.into(),
            network: network.into(),
            image: image.into(),
            tools_image: tools_image.into(),
            registries: AllowedHosts::default(),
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
    #[error("cannot open the port the run containers must not reach")]
    Canary(#[source] std::io::Error),
    #[error(
        "a run container on the network {network} reaches {reached}, which the network's \
         firewall should keep it from"
    )]
    Leaking { network: String, reached: String },
    #[error("the run container {container} did not start: {reason}")]
    NotStarted { container: String, reason: String },
    #[error("the tools container of the image {image} did not start: {reason}")]
    ToolsNotStarted { image: String, reason: String },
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

impl From<ContainersError> for PrepareError {
    fn from(error: ContainersError) -> Self {
        match error {
            ContainersError::ToolsNotStarted { .. } => Self::ToolsUnavailable(error.to_string()),
            _ => Self::Host(error.into()),
        }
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
/// What a run container must not have: an IPv6 address on an interface, which the runs'
/// firewall does not filter. Prints it as something the container reaches.
const IPV6: &str = r#"awk '$6 != "lo" { found = 1 } END { if (found) print "IPv6 on its interfaces" }' /proc/net/if_inet6 2>/dev/null"#;
/// The port the peer container of the isolation check listens on, with `git daemon`.
const PEER_PORT: u16 = 9418;
/// How many times a container is removed again after a failure, waiting twice as long each
/// time from a second.
const REMOVE_ATTEMPTS: u32 = 6;

/// What the isolation check probes, each a host and a port: every address of the host,
/// `hosts`, on its own ports, the `canary`'s and those of what is `forbidden`; what is
/// `forbidden`; the metadata endpoints; and the `peer` container, when there is one.
fn targets(
    forbidden: &[(String, u16)],
    hosts: &[String],
    canary: u16,
    peer: Option<&str>,
) -> Vec<(String, String)> {
    let ports: Vec<u16> = HOST_PORTS
        .into_iter()
        .chain([canary])
        .chain(forbidden.iter().map(|(_, port)| *port))
        .collect();
    hosts
        .iter()
        .map(String::as_str)
        .chain(HOST_NAMES)
        .flat_map(|host| ports.iter().map(move |port| (host.to_owned(), *port)))
        .chain(forbidden.iter().cloned())
        .chain(METADATA.map(|ip| (ip.to_owned(), 80)))
        .chain(peer.map(|peer| (peer.to_owned(), PEER_PORT)))
        .map(|(host, port)| (host, port.to_string()))
        .collect()
}

/// The IPv4 addresses of the host fournil runs on, but its loopback's: a run container sees
/// those of its own there.
fn host_addresses() -> Vec<String> {
    let Ok(interfaces) = nix::ifaddrs::getifaddrs() else {
        warn!("cannot list the host's addresses");
        return Vec::new();
    };
    let mut addresses: Vec<String> = interfaces
        .filter_map(|interface| {
            interface
                .address?
                .as_sockaddr_in()
                .map(nix::sys::socket::SockaddrIn::ip)
        })
        .filter(|ip| !ip.is_loopback())
        .map(|ip| IpAddr::V4(ip).to_string())
        .collect();
    addresses.sort();
    addresses.dedup();
    addresses
}

/// A port fournil opens on every address of its host, which no run may reach: whatever else
/// the host serves, a run that reaches the host reaches it.
struct Canary {
    port: u16,
    accept: AbortHandle,
}

impl Canary {
    async fn open() -> Result<Self, ContainersError> {
        let listener = TcpListener::bind(("0.0.0.0", 0))
            .await
            .map_err(ContainersError::Canary)?;
        let port = listener
            .local_addr()
            .map_err(ContainersError::Canary)?
            .port();
        // Connections must be accepted: once the backlog is full, new ones time out, which
        // the probe would take for a port out of reach.
        let accept = tokio::spawn(async move {
            loop {
                if listener.accept().await.is_err() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        })
        .abort_handle();
        Ok(Self { port, accept })
    }
}

impl Drop for Canary {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// What the run ids of the isolation check's containers start with.
const CHECKING: &str = "isolation-";
/// How long a container of an isolation check is left alone: another runner may be checking.
const CHECK_LIMIT: Duration = Duration::from_mins(10);

/// A run id for a container of the isolation check, its own among the runners of the host.
fn checking(what: &str) -> RunId {
    RunId(format!("{CHECKING}{what}-{}", Uuid::now_v7().simple()))
}

/// The run of a container labelled `labels` and created at `created`, in seconds since the epoch;
/// `None` for one an isolation check may still use.
fn run_of(labels: &HashMap<String, String>, created: i64, now: SystemTime) -> Option<RunId> {
    let run = labels.get(container::RUN_LABEL)?;
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let age = now.saturating_sub(Duration::from_secs(u64::try_from(created).unwrap_or(0)));
    (!run.starts_with(CHECKING) || age > CHECK_LIMIT).then(|| RunId(run.clone()))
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

/// Removes the containers of the run whose engine's container is `name`, and their volumes: the
/// tools container first, which lives in the network of the other.
async fn remove(docker: &Docker, name: &str) -> Result<(), bollard::errors::Error> {
    let options = RemoveContainerOptionsBuilder::default()
        .force(true)
        .v(true)
        .build();
    for container in [&container::tools_name(name), name] {
        gone(
            docker
                .remove_container(container, Some(options.clone()))
                .await,
        )?;
    }
    for volume in container::volumes(name) {
        let removed = docker
            .remove_volume(&volume, None::<RemoveVolumeOptions>)
            .await;
        match removed {
            Err(error) if not_found(&error) => {}
            other => other?,
        }
    }
    Ok(())
}

/// Removes the run's containers; tries again for a minute when the API fails, or while one being
/// removed still holds a volume.
async fn remove_retrying(docker: &Docker, name: &str) {
    for attempt in 0..REMOVE_ATTEMPTS {
        match remove(docker, name).await {
            Ok(()) => {
                debug!(name, "run containers removed");
                return;
            }
            Err(error) => warn!(%error, name, attempt, "cannot remove the run's containers"),
        }
        tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
    }
}

/// Removes a run's containers and their volumes: when told to, or when dropped first.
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
            warn!(container = %self.name, "cannot remove the run's containers");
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

async fn check_image(docker: &Docker, image: &str) -> Result<(), ContainersError> {
    match docker
        .inspect_image(
            image,
            None::<bollard::query_parameters::InspectImageOptions>,
        )
        .await
    {
        Ok(_) => Ok(()),
        Err(e) if not_found(&e) => Err(ContainersError::MissingImage(image.to_owned())),
        Err(e) => Err(e.into()),
    }
}

/// The gateways of the network `name`: the Docker host's addresses on it.
async fn gateways(docker: &Docker, name: &str) -> Result<Vec<String>, ContainersError> {
    let network = match docker.inspect_network(name, None).await {
        Ok(network) => network,
        Err(e) if not_found(&e) => return Err(ContainersError::MissingNetwork(name.to_owned())),
        Err(e) => return Err(e.into()),
    };
    let subnets = network
        .ipam
        .and_then(|ipam| ipam.config)
        .unwrap_or_default();
    if network.enable_ipv6 == Some(true)
        || subnets
            .iter()
            .any(|s| s.subnet.as_deref().is_some_and(|s| s.contains(':')))
    {
        return Err(ContainersError::Ipv6Network(name.to_owned()));
    }
    Ok(subnets.into_iter().filter_map(|s| s.gateway).collect())
}

/// How long pulling a repository's tools image may take: well within what a run has to start, or it
/// would be started over and over, with no attempt counted.
const PULL_LIMIT: Duration = Duration::from_mins(5);

/// The containers of the runs.
#[derive(Clone)]
pub struct Containers {
    config: ContainersConfig,
    docker: Docker,
    /// The host's addresses a run must not reach: those it has on the runs' network, and those
    /// of the host fournil runs on.
    hosts: Vec<String>,
    canary: Arc<Canary>,
}

impl Containers {
    /// The run containers of `config`'s instance, in the newest API version both `docker` and
    /// its engine know, once two containers started on its network prove that it keeps a run off
    /// the Docker host, the other runs, the clouds' metadata and what `config` forbids. fournil
    /// runs on the Docker host, whose addresses it probes as its own.
    ///
    /// # Errors
    ///
    /// The API cannot be reached, the image or the network is missing, the network has IPv6
    /// addresses, or a run container reaches what it must not all the same.
    pub async fn connect(
        docker: Docker,
        config: ContainersConfig,
    ) -> Result<Self, ContainersError> {
        // bollard never negotiates by itself: an engine older than its version answers 400.
        let docker = docker.negotiate_version().await?;
        check_image(&docker, &config.image).await?;
        check_image(&docker, &config.tools_image).await?;
        let mut hosts = gateways(&docker, &config.network).await?;
        hosts.extend(host_addresses());
        hosts.sort();
        hosts.dedup();
        let containers = Self {
            config,
            docker,
            hosts,
            canary: Arc::new(Canary::open().await?),
        };
        Box::pin(containers.check_isolation()).await?;
        Ok(containers)
    }

    fn targets(&self, peer: Option<&str>) -> Vec<(String, String)> {
        targets(&self.config.forbidden, &self.hosts, self.canary.port, peer)
    }

    fn leaking(&self, reached: String) -> ContainersError {
        ContainersError::Leaking {
            network: self.config.network.clone(),
            reached,
        }
    }

    /// Starts two run containers, the second listening, and removes them: fails when the
    /// first reaches the second, the Docker host, a metadata endpoint or what the
    /// configuration forbids, or has an IPv6 address.
    async fn check_isolation(&self) -> Result<(), ContainersError> {
        let (probe, probe_removal) =
            Box::pin(self.start_engine(&checking("check"), &Variables::default())).await?;
        let (peer, peer_removal) =
            Box::pin(self.start_engine(&checking("peer"), &Variables::default())).await?;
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
        let targets = self.targets(Some(&peer_ip));
        let unreached = runner_container::unreached(&probe, IPV6, &targets)
            .await
            .map_err(check(&probe))?;
        drop(listening);
        runner_container::Cleanup::delete(probe_removal).await;
        runner_container::Cleanup::delete(peer_removal).await;
        unreached.map_err(|reached| self.leaking(reached))?;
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

    /// Creates the engine's container of the run and starts it, with the volumes it shares with a
    /// tools container when `variables` has some for one. The guard returned removes whatever the
    /// run has, as does dropping it.
    async fn start_engine(
        &self,
        run: &RunId,
        variables: &Variables,
    ) -> Result<(Shell<DockerExec>, Removal), ContainersError> {
        let name = container::name(&self.config.instance, run);
        let tools = variables.tools.is_some();
        // What a run of the same id left is not this one's.
        remove(&self.docker, &name).await?;
        let removal = Removal::new(self.docker.clone(), name.clone());
        for volume in container::volumes(&name) {
            let request = container::volume(&volume, &self.config.instance, run);
            self.docker.create_volume(request).await?;
        }
        let body = container::engine(run, &self.config, &variables.engine, tools);
        self.start(&name, body)
            .await?
            .map_err(|reason| ContainersError::NotStarted {
                container: name.clone(),
                reason,
            })?;
        debug!(container = %name, "run container started");
        let shell = Shell::new(DockerExec::new(self.docker.clone(), name));
        Ok((shell, removal))
    }

    /// Creates the container `name` and starts it; says why it does not run, if it does not.
    async fn start(
        &self,
        name: &str,
        body: ContainerCreateBody,
    ) -> Result<Result<(), String>, bollard::errors::Error> {
        let options = CreateContainerOptionsBuilder::default().name(name).build();
        self.docker.create_container(Some(options), body).await?;
        self.docker.start_container(name, None).await?;
        let inspected = self.docker.inspect_container(name, None).await?;
        let state = inspected.state.unwrap_or_default();
        Ok(if state.running == Some(true) {
            Ok(())
        } else {
            Err(state.error.unwrap_or_else(|| "not running".to_owned()))
        })
    }

    /// Starts the run's containers, once the engine's reaches nothing it must not: the network's
    /// firewall can be lost while fournil runs, with the engine or the host firewall restarted.
    /// The tools container, in the same network namespace, reaches what the engine's does.
    async fn start_isolated(
        &self,
        run: &RunId,
        variables: Variables,
    ) -> Result<(Shells<DockerExec>, Removal), ContainersError> {
        let (engine, removal) = Box::pin(self.start_engine(run, &variables)).await?;
        let unreached = runner_container::unreached(&engine, IPV6, &self.targets(None))
            .await
            .map_err(|source| ContainersError::Check {
                container: engine.container().to_owned(),
                source,
            })?;
        unreached.map_err(|reached| self.leaking(reached))?;
        let tools = match &variables.tools {
            Some(env) => Some(self.start_tools(run, env).await?),
            None => None,
        };
        Ok((Shells { engine, tools }, removal))
    }

    /// Pulls `image`, a repository's own, unless the host has it. Never the operator's, which a
    /// registry could hold under the same name.
    async fn pull_missing(&self, image: &ToolsImage) -> Result<(), ContainersError> {
        match check_image(&self.docker, image.as_str()).await {
            Err(ContainersError::MissingImage(_)) => {}
            found => return found,
        }
        info!(%image, "pulling a repository's tools image");
        let options = CreateImageOptionsBuilder::default()
            .from_image(image.as_str())
            .build();
        let pulled = self
            .docker
            .create_image(Some(options), None, None)
            .try_for_each(|_| std::future::ready(Ok(())));
        let reason = match tokio::time::timeout(PULL_LIMIT, pulled).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => format!("cannot pull it: {error}"),
            Err(_) => format!("not pulled within {PULL_LIMIT:?}"),
        };
        Err(ContainersError::ToolsNotStarted {
            image: image.to_string(),
            reason,
        })
    }

    async fn start_tools(
        &self,
        run: &RunId,
        env: &BTreeMap<String, String>,
    ) -> Result<Shell<DockerExec>, ContainersError> {
        let name = container::tools_name(&container::name(&self.config.instance, run));
        let image = &self.config.tools_image;
        let body = container::tools(run, &self.config, env);
        // The engine refuses to create or start a container for a fault of its image: the image is
        // missing, or cannot run the relay.
        let started = match self.start(&name, body).await {
            Err(bollard::errors::Error::DockerResponseServerError { message, .. }) => Err(message),
            started => started?,
        };
        started.map_err(|reason| ContainersError::ToolsNotStarted {
            image: image.clone(),
            reason,
        })?;
        debug!(container = %name, image, "tools container started");
        Ok(Shell::new(DockerExec::new(self.docker.clone(), name)))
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
        env: RunEnv,
    ) -> Result<DockerPlace, PrepareError> {
        let config = &self.config;
        let name = container::name(&config.instance, &layout.run);
        let mut containers = self.clone();
        containers.config.tools_image =
            runner_container::tools_image(layout, &config.tools_image, &config.registries)?;
        if let Some(Tooling::Image(image)) = &layout.tools {
            self.pull_missing(image).await?;
        }
        let start = |variables| Box::pin(containers.start_isolated(&layout.run, variables));
        runner_container::prepare(&name, git, layout, invocation, env, start).await
    }

    async fn places(&self) -> PortResult<Vec<RunId>> {
        let options = ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&container::filters(&self.config.instance))
            .build();
        let listed = self.docker.list_containers(Some(options)).await;
        // The volumes of a run outlive its containers when these end at their deadline.
        let options = ListVolumesOptionsBuilder::default()
            .filters(&container::filters(&self.config.instance))
            .build();
        let volumes = self.docker.list_volumes(Some(options)).await;
        let now = SystemTime::now();
        let containers = listed.map_err(ContainersError::from)?.into_iter();
        let volumes = volumes.map_err(ContainersError::from)?.volumes;
        let runs: BTreeSet<_> = containers
            .filter_map(|c| run_of(&c.labels?, c.created.unwrap_or_default(), now))
            .chain(volumes.into_iter().flatten().filter_map(|volume| {
                let created = volume
                    .created_at
                    .and_then(|at| at.parse::<Timestamp>().ok());
                let created = created.map_or(0, Timestamp::as_second);
                run_of(&volume.labels, created, now)
            }))
            .collect();
        Ok(runs.into_iter().collect())
    }

    async fn discard(&self, run: &RunId) -> PortResult<()> {
        let removed = remove(&self.docker, &container::name(&self.config.instance, run)).await;
        Ok(removed.map_err(ContainersError::from)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(targets: &[(String, String)], host: &str, port: &str) -> bool {
        targets.contains(&(host.to_owned(), port.to_owned()))
    }

    /// Whether a container of `run` created `age` ago is that of a run.
    fn is_of_a_run(run: &str, age: Duration) -> bool {
        let labels = HashMap::from([(container::RUN_LABEL.to_owned(), run.to_owned())]);
        let now = UNIX_EPOCH + Duration::from_hours(24);
        let created = Duration::from_hours(24).saturating_sub(age).as_secs();
        run_of(&labels, created.try_into().unwrap(), now).is_some()
    }

    #[test]
    fn leaves_alone_the_isolation_check_another_runner_may_be_making() {
        let peer = checking("peer").0;

        let young = is_of_a_run(&peer, Duration::from_mins(1));

        assert!(!young);
        assert!(is_of_a_run(&peer, CHECK_LIMIT * 2));
        assert!(is_of_a_run("r1", Duration::ZERO));
    }

    #[test]
    fn probes_the_host_on_the_ports_of_what_is_forbidden() {
        let forbidden = vec![("db.internal".to_owned(), 5432)];

        let targets = targets(&forbidden, &["172.30.0.1".to_owned()], 40000, None);

        assert!(has(&targets, "172.30.0.1", "5432"), "{targets:?}");
        assert!(has(&targets, "db.internal", "5432"), "{targets:?}");
    }

    #[test]
    fn probes_the_docker_api_on_the_host() {
        let targets = targets(&[], &["172.30.0.1".to_owned()], 40000, None);

        assert!(has(&targets, "172.30.0.1", "2375"), "{targets:?}");
        assert!(has(&targets, "host.docker.internal", "2376"), "{targets:?}");
    }

    #[test]
    fn probes_the_canary_on_every_address_of_the_host() {
        let hosts = ["172.30.0.1".to_owned(), "203.0.113.7".to_owned()];

        let targets = targets(&[], &hosts, 40000, None);

        assert!(has(&targets, "172.30.0.1", "40000"), "{targets:?}");
        assert!(has(&targets, "203.0.113.7", "40000"), "{targets:?}");
        assert!(
            has(&targets, "host.containers.internal", "40000"),
            "{targets:?}"
        );
    }

    #[test]
    fn probes_the_metadata_endpoints_and_the_peer() {
        let targets = targets(&[], &[], 40000, Some("172.30.0.3"));

        assert!(has(&targets, "169.254.169.254", "80"), "{targets:?}");
        assert!(has(&targets, "172.30.0.3", "9418"), "{targets:?}");
    }

    #[test]
    fn lists_the_host_s_addresses_but_its_loopback() {
        let addresses = host_addresses();

        assert!(
            addresses.iter().all(|a| !a.starts_with("127.")),
            "{addresses:?}"
        );
    }

    #[tokio::test]
    async fn accepts_more_connections_than_its_backlog_holds() {
        let canary = Canary::open().await.unwrap();
        let connect = async {
            for _ in 0..2000 {
                tokio::net::TcpStream::connect(("127.0.0.1", canary.port)).await?;
            }
            std::io::Result::Ok(())
        };

        let connected = tokio::time::timeout(Duration::from_secs(20), connect).await;

        assert!(matches!(connected, Ok(Ok(()))), "{connected:?}");
    }
}
