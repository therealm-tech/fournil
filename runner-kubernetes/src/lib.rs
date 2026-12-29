//! The host that runs each engine in a Kubernetes pod of its own: no service account token, no
//! Secret but its own, and the network the run namespace's policies allow.

mod exec;
mod place;
pub mod pod;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use domain::config::AllowedHosts;
use domain::ports::engine::Invocation;
use domain::ports::{PortError, PortResult};
use domain::run::{RunDirs, RunId};
use k8s_openapi::api::core::v1::{Pod, Secret};
use k8s_openapi::api::networking::v1::NetworkPolicy;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use k8s_openapi::jiff::Timestamp;
use kube::api::{DeleteParams, ListParams, PostParams};
use kube::runtime::wait::await_condition;
use kube::{Api, Client};
use runner_container::exec::Shell;
use runner_container::{ContainerPlace, ContainerProcess, Shells, Variables};
use runner_local::host::{Host, Layout, PrepareError, RunEnv};
use runner_local::{Git, HostRunner};
use tracing::{debug, info};
use uuid::Uuid;

use crate::exec::PodExec;

/// A run's pod.
pub type PodPlace = ContainerPlace<PodExec, place::Cleanup>;
/// The engine, run in its pod.
pub type PodProcess = ContainerProcess<PodExec>;

/// A runner starting each engine in a pod of its own.
pub type KubernetesRunner<E, A, G> = HostRunner<E, A, G, Pods>;

/// Where and how the run pods start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodsConfig {
    /// The namespace of the run pods, which holds nothing else.
    pub namespace: String,
    /// The image with the engine and the tools every run needs.
    pub image: String,
    /// The image the agents' commands run in, unless their repository has its own.
    pub tools_image: String,
    /// The registries a repository's own image may come from.
    pub registries: AllowedHosts,
    /// The `RuntimeClass` of the run pods, a sandboxing runtime such as gVisor's.
    pub runtime_class: Option<String>,
    /// The resources each run pod requests, and its limits, as Kubernetes quantities.
    pub requests: BTreeMap<String, String>,
    pub limits: BTreeMap<String, String>,
    /// The most a run's files, its workspace, mirrors and tools, may take.
    pub storage: Option<String>,
    /// How long a run pod may take to start, its image pulled.
    pub start_timeout: Duration,
    /// How long a run pod may live: the cluster kills it past that, whatever fournil does.
    pub deadline: Duration,
}

impl PodsConfig {
    #[must_use]
    pub fn new(
        namespace: impl Into<String>,
        image: impl Into<String>,
        tools_image: impl Into<String>,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            image: image.into(),
            tools_image: tools_image.into(),
            registries: AllowedHosts::default(),
            runtime_class: None,
            requests: BTreeMap::new(),
            limits: BTreeMap::new(),
            storage: None,
            start_timeout: Duration::from_mins(5),
            deadline: Duration::from_hours(24),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PodsError {
    #[error("cannot reach the Kubernetes API")]
    Api(#[from] kube::Error),
    #[error(
        "cannot read the in-cluster configuration: with `[runner.kubernetes]`, fournil runs in the cluster itself"
    )]
    InCluster(#[from] kube::config::InClusterError),
    #[error(
        "no NetworkPolicy of the namespace {0} isolates the run pods, in and out: apply the run \
         namespace's manifests first"
    )]
    Unisolated(String),
    #[error(
        "a run pod of the namespace {namespace} reaches {reached}, which its NetworkPolicy \
         should keep it from: does the cluster's CNI enforce NetworkPolicies?"
    )]
    Leaking { namespace: String, reached: String },
    #[error("the run pod {pod} did not start: {reason}")]
    NotStarted { pod: String, reason: String },
    #[error("the tools container of the image {image} did not start: {reason}")]
    ToolsNotStarted { image: String, reason: String },
    #[error("cannot prepare the run pod {pod}: {source}")]
    Prepare {
        pod: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl From<PodsError> for PortError {
    fn from(error: PodsError) -> Self {
        Self::Other(Box::new(error))
    }
}

impl From<PodsError> for PrepareError {
    fn from(error: PodsError) -> Self {
        match error {
            PodsError::ToolsNotStarted { .. } => Self::ToolsUnavailable(error.to_string()),
            _ => Self::Host(error.into()),
        }
    }
}

/// A client of the cluster fournil runs in.
///
/// # Errors
///
/// fournil runs outside a cluster, or its in-cluster configuration cannot be read.
pub fn client() -> Result<Client, PodsError> {
    Ok(Client::try_from(kube::Config::incluster()?)?)
}

/// Adds the API server's address to the targets of the isolation probe.
const API_SERVER: &str =
    r#"set -- "$KUBERNETES_SERVICE_HOST" "${KUBERNETES_SERVICE_PORT:-443}" "$@""#;

/// What the run ids of the isolation check's pods start with.
const CHECKING: &str = "isolation-check-";
/// How long the pod of an isolation check is left alone once it had the time to start: another
/// runner may be checking.
const CHECK_LIMIT: Duration = Duration::from_mins(10);

/// The run of a pod or a Secret described by `meta`; `None` for one an isolation check may still
/// use, as it does for `checked_within`.
fn run_of(meta: &ObjectMeta, checked_within: Duration, now: Timestamp) -> Option<RunId> {
    let run = meta.labels.as_ref()?.get(pod::RUN_LABEL)?;
    let checking = run.starts_with(CHECKING)
        && meta
            .creation_timestamp
            .as_ref()
            .is_some_and(|created| now.duration_since(created.0).unsigned_abs() < checked_within);
    (!checking).then(|| RunId(run.clone()))
}

/// Deleted, or gone already.
fn gone(deleted: Result<(), kube::Error>) -> Result<(), kube::Error> {
    match deleted {
        Err(kube::Error::Api(status)) if status.code == 404 => Ok(()),
        other => other,
    }
}

/// Whether `policy` applies to every run pod, in both directions.
fn isolates_runs(policy: &NetworkPolicy) -> bool {
    let Some(spec) = &policy.spec else {
        return false;
    };
    let types = spec.policy_types.clone().unwrap_or_default();
    let run_labels = [pod::NAME_LABEL, pod::COMPONENT_LABEL, pod::MANAGED_BY_LABEL];
    let selects_runs = spec.pod_selector.as_ref().is_none_or(|selector| {
        selector
            .match_expressions
            .as_ref()
            .is_none_or(Vec::is_empty)
            && selector.match_labels.iter().flatten().all(|(k, v)| {
                run_labels
                    .iter()
                    .any(|(label, value)| k == label && v == value)
            })
    });
    selects_runs && types.iter().any(|t| t == "Ingress") && types.iter().any(|t| t == "Egress")
}

/// The pods of the runs.
#[derive(Clone)]
pub struct Pods {
    config: PodsConfig,
    api: Api<Pod>,
    secrets: Api<Secret>,
}

impl Pods {
    /// The run pods of `config`'s namespace, once a network policy there isolates them and a
    /// pod started there proves it.
    ///
    /// # Errors
    ///
    /// The API cannot be reached, no network policy isolates the run pods, or a run pod reaches
    /// the API server, its node or a cloud's metadata endpoint all the same.
    pub async fn connect(client: Client, config: PodsConfig) -> Result<Self, PodsError> {
        let namespace = &config.namespace;
        let policies: Api<NetworkPolicy> = Api::namespaced(client.clone(), namespace);
        let listed = policies.list(&ListParams::default()).await?;
        if !listed.items.iter().any(isolates_runs) {
            return Err(PodsError::Unisolated(namespace.clone()));
        }
        let pods = Self {
            api: Api::namespaced(client.clone(), namespace),
            secrets: Api::namespaced(client, namespace),
            config,
        };
        Box::pin(pods.check_isolation()).await?;
        Ok(pods)
    }

    /// Starts a run pod and deletes it: `start` fails when the pod is not isolated.
    async fn check_isolation(&self) -> Result<(), PodsError> {
        let run = RunId(format!("{CHECKING}{}", Uuid::now_v7().simple()));
        let (_, cleanup, _) = Box::pin(self.start(&run, &Variables::default())).await?;
        runner_container::Cleanup::delete(cleanup).await;
        info!(namespace = %self.config.namespace, "the run pods are isolated");
        Ok(())
    }

    /// Waits until the pod `started` reaches none of the API server, its node's kubelet and API
    /// port, and the clouds' metadata endpoints: the CNI applies a `NetworkPolicy` to a new pod
    /// some time after it starts.
    async fn isolated(&self, shell: &Shell<PodExec>, started: &Pod) -> Result<(), PodsError> {
        let node = started
            .status
            .as_ref()
            .and_then(|s| s.host_ip.clone())
            .unwrap_or_default();
        let targets: Vec<_> = [
            (node.as_str(), "10250"),
            (node.as_str(), "6443"),
            ("169.254.169.254", "80"),
            ("168.63.129.16", "80"),
        ]
        .into_iter()
        .map(|(host, port)| (host.to_owned(), port.to_owned()))
        .collect();
        runner_container::unreached(shell, API_SERVER, &targets)
            .await
            .map_err(|e| PodsError::Prepare {
                pod: shell.container().to_owned(),
                source: e.into(),
            })?
            .map_err(|reached| PodsError::Leaking {
                namespace: self.config.namespace.clone(),
                reached,
            })
    }

    /// Creates the run's pod, then its Secret holding `variables`, and waits until the pod runs.
    /// The guard returned deletes both, as does dropping it.
    async fn start(
        &self,
        run: &RunId,
        variables: &Variables,
    ) -> Result<(Shells<PodExec>, place::Cleanup, Pod), PodsError> {
        let name = pod::name(run);
        let post = PostParams::default();
        // Armed before anything exists, should the run end, or this be dropped, on the way.
        let cleanup = place::Cleanup::new(self.api.clone(), self.secrets.clone(), name.clone());
        let created = self
            .api
            .create(&post, &pod::pod(run, &self.config, variables))
            .await?;
        self.secrets
            .create(&post, &pod::secret(&created, run, variables))
            .await?;
        debug!(pod = %name, "run pod created");
        let started = self.started(&name).await?;
        let shell = |container| Shell::new(PodExec::new(self.api.clone(), name.clone(), container));
        let shells = Shells {
            engine: shell(pod::ENGINE),
            tools: variables.tools.as_ref().map(|_| shell(pod::TOOLS)),
        };
        self.isolated(&shells.engine, &started).await?;
        Ok((shells, cleanup, started))
    }

    /// Waits until the pod's containers run, or one cannot; returns the pod then.
    async fn started(&self, name: &str) -> Result<Pod, PodsError> {
        let not_started = |reason: String| PodsError::NotStarted {
            pod: name.to_owned(),
            reason,
        };
        let settled = await_condition(self.api.clone(), name, |pod: Option<&Pod>| {
            pod.is_none_or(|p| place::running(p) || place::failed(p).is_some())
        });
        let timeout = self.config.start_timeout;
        let Ok(settled) = tokio::time::timeout(timeout, settled).await else {
            let reason = format!("still pending after {timeout:?}");
            return Err(match self.api.get(name).await {
                Ok(pod) if place::lacks_its_tools(&pod) => PodsError::ToolsNotStarted {
                    image: self.config.tools_image.clone(),
                    reason,
                },
                _ => not_started(reason),
            });
        };
        let pod = settled.map_err(|e| not_started(e.to_string()))?;
        let pod = pod.ok_or_else(|| not_started("deleted".to_owned()))?;
        match place::failed(&pod) {
            Some(failure) if failure.tools => Err(PodsError::ToolsNotStarted {
                image: self.config.tools_image.clone(),
                reason: failure.reason,
            }),
            Some(failure) => Err(not_started(failure.reason)),
            None => Ok(pod),
        }
    }
}

impl Host for Pods {
    type Place = PodPlace;

    fn dirs(&self, layout: &Layout) -> RunDirs {
        runner_container::dirs(layout)
    }

    async fn prepare(
        &self,
        git: &Git,
        layout: &Layout,
        invocation: Invocation,
        env: RunEnv,
    ) -> Result<PodPlace, PrepareError> {
        let name = pod::name(&layout.run);
        let mut pods = self.clone();
        pods.config.tools_image = runner_container::tools_image(
            layout,
            &self.config.tools_image,
            &self.config.registries,
        )?;
        let start = async |variables: Variables| {
            let (shells, cleanup, _) = Box::pin(pods.start(&layout.run, &variables)).await?;
            Ok::<_, PodsError>((shells, cleanup))
        };
        runner_container::prepare(&name, git, layout, invocation, env, start).await
    }

    async fn places(&self) -> PortResult<Vec<RunId>> {
        let selected = ListParams::default().labels(&pod::selector());
        let pods = self.api.list_metadata(&selected).await;
        let secrets = self.secrets.list_metadata(&selected).await;
        let pods = pods.map_err(PodsError::from)?.items;
        let secrets = secrets.map_err(PodsError::from)?.items;
        let checked_within = self.config.start_timeout + CHECK_LIMIT;
        let now = Timestamp::now();
        let metas = pods.iter().map(|pod| &pod.metadata);
        let runs: BTreeSet<_> = metas
            .chain(secrets.iter().map(|secret| &secret.metadata))
            .filter_map(|meta| run_of(meta, checked_within, now))
            .collect();
        Ok(runs.into_iter().collect())
    }

    async fn discard(&self, run: &RunId) -> PortResult<()> {
        let name = pod::name(run);
        let now = DeleteParams::default().grace_period(0);
        gone(self.api.delete(&name, &now).await.map(drop)).map_err(PodsError::from)?;
        gone(self.secrets.delete(&name, &now).await.map(drop)).map_err(PodsError::from)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use k8s_openapi::api::networking::v1::NetworkPolicySpec;
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::{LabelSelector, Time};

    use super::*;

    fn policy(labels: &[(&str, &str)], types: &[&str]) -> NetworkPolicy {
        NetworkPolicy {
            spec: Some(NetworkPolicySpec {
                pod_selector: Some(LabelSelector {
                    match_labels: Some(
                        labels
                            .iter()
                            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                            .collect(),
                    ),
                    ..LabelSelector::default()
                }),
                policy_types: Some(types.iter().map(|t| (*t).to_owned()).collect()),
                ..NetworkPolicySpec::default()
            }),
            ..NetworkPolicy::default()
        }
    }

    #[test]
    fn leaves_alone_the_isolation_check_another_runner_may_be_making() {
        let now = Timestamp::now();
        let aged = |run: &str, seconds: i64| ObjectMeta {
            labels: Some([(pod::RUN_LABEL.to_owned(), run.to_owned())].into()),
            creation_timestamp: Some(Time(
                Timestamp::from_second(now.as_second() - seconds).unwrap(),
            )),
            ..ObjectMeta::default()
        };

        let runs = [
            ("isolation-check-1", 60),
            ("isolation-check-2", 1200),
            ("r1", 0),
        ]
        .map(|(run, age)| run_of(&aged(run, age), CHECK_LIMIT, now));

        let found = runs.map(|run| run.map(|run| run.0));
        assert_eq!(
            found,
            [None, Some("isolation-check-2".into()), Some("r1".into())]
        );
    }

    #[test]
    fn counts_a_policy_on_the_run_pods_both_ways_as_isolating_them() {
        let policy = policy(
            &[("app.kubernetes.io/component", "run")],
            &["Ingress", "Egress"],
        );

        assert!(isolates_runs(&policy));
    }

    #[test]
    fn counts_a_policy_on_every_pod_as_isolating_them() {
        let policy = policy(&[], &["Ingress", "Egress"]);

        assert!(isolates_runs(&policy));
    }

    #[test]
    fn does_not_count_a_policy_on_ingress_alone() {
        let policy = policy(&[("app.kubernetes.io/component", "run")], &["Ingress"]);

        assert!(!isolates_runs(&policy));
    }

    #[test]
    fn does_not_count_a_policy_on_other_pods() {
        let policy = policy(&[("app", "other")], &["Ingress", "Egress"]);

        assert!(!isolates_runs(&policy));
    }
}
