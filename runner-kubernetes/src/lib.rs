//! The host that runs each engine in a Kubernetes pod of its own: no service account token, no
//! Secret but its own, and the network the run namespace's policies allow.

mod archive;
mod exec;
mod place;
pub mod pod;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use domain::ports::engine::Invocation;
use domain::ports::{PortError, PortResult};
use domain::run::RunDirs;
use k8s_openapi::api::core::v1::{Pod, Secret};
use k8s_openapi::api::networking::v1::NetworkPolicy;
use kube::api::{DeleteParams, ListParams, PostParams};
use kube::runtime::wait::await_condition;
use kube::{Api, Client};
use runner_local::host::{self, Host, Layout};
use runner_local::{Env, Git, HostRunner};
use tracing::{debug, info};

use crate::archive::Source;
use crate::exec::Shell;
pub use crate::place::{PodPlace, PodProcess};

/// A runner starting each engine in a pod of its own.
pub type KubernetesRunner<E, A, B> = HostRunner<E, A, B, Pods>;

/// Where and how the run pods start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodsConfig {
    /// The namespace of the run pods, which holds nothing else.
    pub namespace: String,
    /// The image with the engine and the tools every run needs.
    pub image: String,
    /// The `RuntimeClass` of the run pods, a sandboxing runtime such as gVisor's.
    pub runtime_class: Option<String>,
    /// The resources each run pod requests, and its limits, as Kubernetes quantities.
    pub requests: BTreeMap<String, String>,
    pub limits: BTreeMap<String, String>,
    /// The most a run's files, its workspace, mirrors and tools, may take.
    pub storage: Option<String>,
    /// How long a run pod may take to start, its image pulled.
    pub start_timeout: Duration,
}

impl PodsConfig {
    #[must_use]
    pub fn new(namespace: impl Into<String>, image: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            image: image.into(),
            runtime_class: None,
            requests: BTreeMap::new(),
            limits: BTreeMap::new(),
            storage: None,
            start_timeout: Duration::from_mins(5),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PodsError {
    #[error("cannot reach the Kubernetes API")]
    Api(#[from] kube::Error),
    #[error("cannot read the kubeconfig {path}")]
    Kubeconfig {
        path: std::path::PathBuf,
        #[source]
        source: kube::config::KubeconfigError,
    },
    #[error("cannot read the in-cluster configuration")]
    InCluster(#[from] kube::config::InClusterError),
    #[error(
        "no NetworkPolicy of the namespace {0} isolates the run pods, in and out: apply the run \
         namespace's manifests first"
    )]
    Unisolated(String),
    #[error("the run pod {pod} did not start: {reason}")]
    NotStarted { pod: String, reason: String },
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

/// A client of the cluster fournil runs in, or of the current context of `kubeconfig`.
///
/// # Errors
///
/// The kubeconfig, or the in-cluster configuration, cannot be read.
pub async fn client(kubeconfig: Option<&Path>) -> Result<Client, PodsError> {
    let config = match kubeconfig {
        Some(path) => {
            let kubeconfig_error = |source| PodsError::Kubeconfig {
                path: path.to_owned(),
                source,
            };
            let read = kube::config::Kubeconfig::read_from(path).map_err(kubeconfig_error)?;
            kube::Config::from_custom_kubeconfig(read, &kube::config::KubeConfigOptions::default())
                .await
                .map_err(kubeconfig_error)?
        }
        None => kube::Config::incluster()?,
    };
    Ok(Client::try_from(config)?)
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
    /// The run pods of `config`'s namespace, once a network policy there isolates them; the
    /// pods and Secrets a previous fournil left there are deleted.
    ///
    /// # Errors
    ///
    /// The API cannot be reached, or no network policy isolates the run pods.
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
        pods.delete_leftovers().await?;
        Ok(pods)
    }

    /// Deletes the run pods and Secrets a previous fournil left: their runs died with it.
    async fn delete_leftovers(&self) -> Result<(), PodsError> {
        let selected = ListParams::default().labels(&pod::selector());
        let pods = self.api.list_metadata(&selected).await?;
        let secrets = self.secrets.list_metadata(&selected).await?;
        if !pods.items.is_empty() || !secrets.items.is_empty() {
            info!(
                pods = pods.items.len(),
                secrets = secrets.items.len(),
                "deleting the runs a previous fournil left"
            );
        }
        let now = DeleteParams::default().grace_period(0);
        for name in pods.items.iter().filter_map(|p| p.metadata.name.as_ref()) {
            self.api.delete(name, &now).await?;
        }
        for name in secrets
            .items
            .iter()
            .filter_map(|s| s.metadata.name.as_ref())
        {
            self.secrets.delete(name, &now).await?;
        }
        Ok(())
    }

    /// Waits until the pod's container runs, or cannot.
    async fn started(&self, name: &str) -> Result<(), PodsError> {
        let not_started = |reason: String| PodsError::NotStarted {
            pod: name.to_owned(),
            reason,
        };
        let settled = await_condition(self.api.clone(), name, |pod: Option<&Pod>| {
            pod.is_none_or(|p| place::running(p) || place::failed(p).is_some())
        });
        let timeout = self.config.start_timeout;
        let pod = tokio::time::timeout(timeout, settled)
            .await
            .map_err(|_| not_started(format!("still pending after {timeout:?}")))?
            .map_err(|e| not_started(e.to_string()))?;
        match pod.as_ref().map(place::failed) {
            None => Err(not_started("deleted".to_owned())),
            Some(Some(reason)) => Err(not_started(reason)),
            Some(None) => Ok(()),
        }
    }
}

/// The variables of the run's Secret: its home, then `env`, then the invocation's own.
fn secret_env(env: Env, invocation: &Invocation) -> BTreeMap<String, String> {
    std::iter::once(("HOME".to_owned(), pod::HOME.to_owned()))
        .chain(env)
        .chain(invocation.env.iter().cloned())
        .collect()
}

impl Host for Pods {
    type Place = PodPlace;

    fn dirs(&self, layout: &Layout) -> RunDirs {
        RunDirs {
            workspace: pod::WORKSPACE.into(),
            engine_state: pod::ENGINE_STATE.into(),
            mirrors: layout
                .mirrors
                .as_ref()
                .map_or_else(Default::default, |_| pod::MIRRORS.into()),
        }
    }

    async fn prepare(
        &self,
        git: &Git,
        layout: &Layout,
        invocation: Invocation,
        env: Env,
    ) -> PortResult<PodPlace> {
        let name = pod::name(&layout.run);
        let prepare = |source: Box<dyn std::error::Error + Send + Sync>| PodsError::Prepare {
            pod: name.clone(),
            source,
        };
        git.run(
            &layout.workspace,
            &["remote", "set-url", "origin", pod::ORIGIN],
        )
        .await
        .map_err(|e| prepare(e.into()))?;
        let archive = layout.run_dir.join("upload.tar");
        let stdin = invocation.stdin.clone().unwrap_or_default();
        let size = pack(layout, stdin, &archive)
            .await
            .map_err(|e| prepare(e.into()))?;
        let env = secret_env(env, &invocation);
        let names: Vec<String> = env.keys().cloned().collect();
        let post = PostParams::default();
        let secret = pod::secret(&layout.run, &self.config.namespace, env);
        // Deletes the pod and its Secret should the run end before it starts, or `prepare` be
        // dropped on the way.
        let cleanup = place::Cleanup::new(self.api.clone(), self.secrets.clone(), name.clone());
        self.secrets
            .create(&post, &secret)
            .await
            .map_err(PodsError::Api)?;
        self.api
            .create(&post, &pod::pod(&layout.run, &self.config))
            .await
            .map_err(PodsError::Api)?;
        debug!(pod = %name, "run pod created");
        self.started(&name).await?;
        let shell = Shell::new(self.api.clone(), name.clone());
        upload(&shell, &archive, size)
            .await
            .map_err(|e| prepare(e.into()))?;
        let _ = tokio::fs::remove_file(&archive).await;
        let tools = if host::has_mise_config(&layout.workspace) {
            place::mise(&shell, &names)
                .await
                .map_err(|e| prepare(e.into()))?
        } else {
            Vec::new()
        };
        info!(pod = %name, "run pod ready");
        Ok(PodPlace::new(place::Ready {
            shell,
            cleanup,
            invocation,
            tools,
            engine_state: layout.engine_state.clone(),
            origin: layout.origin.clone(),
            run_dir: layout.run_dir.clone(),
        }))
    }
}

/// Writes the archive of what the run's pod starts with into `into`: the ticket's repository,
/// its workspace, the mirrors, the engine's state, the home and the engine's input.
async fn pack(layout: &Layout, stdin: String, into: &Path) -> std::io::Result<u64> {
    let (layout, into) = (layout.clone(), into.to_owned());
    tokio::task::spawn_blocking(move || {
        let mut entries = vec![
            ("origin.git", Source::Dir(&layout.origin)),
            ("workspace", Source::Dir(&layout.workspace)),
            ("engine", Source::Dir(&layout.engine_state)),
            (
                "home",
                layout.home.as_deref().map_or(Source::EmptyDir, Source::Dir),
            ),
            ("stdin", Source::File(stdin.as_bytes())),
        ];
        if let Some(mirrors) = &layout.mirrors {
            entries.push(("mirrors", Source::Dir(mirrors)));
        }
        archive::pack(&entries, &into)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Extracts the archive at `archive`, `size` bytes long, into the pod's run directory.
async fn upload(shell: &Shell, archive: &Path, size: u64) -> Result<(), exec::ExecError> {
    let file = tokio::fs::File::open(archive).await?;
    let command = format!("head -c {size} | tar -x -f - -C {}", pod::ROOT);
    shell
        .run(
            vec!["sh".to_owned(), "-c".to_owned(), command],
            Some((file, size)),
            None,
        )
        .await?;
    debug!(size, "run files uploaded");
    Ok(())
}

#[cfg(test)]
mod tests {
    use k8s_openapi::api::networking::v1::NetworkPolicySpec;
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::LabelSelector;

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

    #[test]
    fn puts_the_invocation_s_variables_over_the_runner_s() {
        let env = vec![("FOURNIL_BROKER_TOKEN".to_owned(), "old".to_owned())];
        let invocation = Invocation {
            program: "pi".into(),
            args: Vec::new(),
            env: vec![("FOURNIL_BROKER_TOKEN".to_owned(), "t".to_owned())],
            stdin: None,
            files: Vec::new(),
        };

        let secret = secret_env(env, &invocation);

        assert_eq!(secret["FOURNIL_BROKER_TOKEN"], "t");
        assert_eq!(secret["HOME"], "/fournil/home");
    }
}
