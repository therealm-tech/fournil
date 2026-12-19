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
use domain::run::{RunDirs, RunId};
use k8s_openapi::api::core::v1::{Pod, Secret};
use k8s_openapi::api::networking::v1::NetworkPolicy;
use kube::api::{DeleteParams, ListParams, PostParams};
use kube::runtime::wait::await_condition;
use kube::{Api, Client};
use runner_local::host::{self, Host, Layout};
use runner_local::{Env, Git, HostRunner};
use tracing::{debug, info};

use crate::archive::Source;
use crate::exec::{LONG, QUICK, Shell};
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
    /// How long a run pod may live: the cluster kills it past that, whatever fournil does.
    pub deadline: Duration,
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
            deadline: Duration::from_hours(24),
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
    #[error(
        "a run pod of the namespace {namespace} reaches {reached}, which its NetworkPolicy \
         should keep it from: does the cluster's CNI enforce NetworkPolicies?"
    )]
    Leaking { namespace: String, reached: String },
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

/// Prints each `<host> <port>` pair of its arguments, and the API server's address, that it
/// can open a TCP connection to within three seconds, trying them all at once.
const PROBE: &str = r#"set -- "$KUBERNETES_SERVICE_HOST" "${KUBERNETES_SERVICE_PORT:-443}" "$@"
while [ "$#" -gt 1 ]; do
  if [ -n "$1" ]; then
    timeout 3 bash -c 'exec 3<>"/dev/tcp/$0/$1" && echo "$0:$1"' "$1" "$2" 2>/dev/null &
  fi
  shift 2
done
wait"#;
/// How long a new run pod may take to be isolated.
const ISOLATION_WAIT: Duration = Duration::from_secs(30);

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
    /// pod started there proves it; the pods and Secrets a previous fournil left there are
    /// deleted.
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
        pods.delete_leftovers().await?;
        Box::pin(pods.check_isolation()).await?;
        Ok(pods)
    }

    /// Starts a run pod and deletes it: `start` fails when the pod is not isolated.
    async fn check_isolation(&self) -> Result<(), PodsError> {
        let run = RunId("isolation-check".to_owned());
        let (_, cleanup, _) = Box::pin(self.start(&run, BTreeMap::new())).await?;
        cleanup.delete().await;
        info!(namespace = %self.config.namespace, "the run pods are isolated");
        Ok(())
    }

    /// Waits until the pod `started` reaches none of the API server, its node's kubelet and API
    /// port, and the clouds' metadata endpoints: the CNI applies a `NetworkPolicy` to a new pod
    /// some time after it starts.
    async fn isolated(&self, shell: &Shell, started: &Pod) -> Result<(), PodsError> {
        let node = started
            .status
            .as_ref()
            .and_then(|s| s.host_ip.clone())
            .unwrap_or_default();
        let mut command = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            PROBE.to_owned(),
            "sh".to_owned(),
        ];
        for (host, port) in [
            (node.as_str(), "10250"),
            (node.as_str(), "6443"),
            ("169.254.169.254", "80"),
            ("168.63.129.16", "80"),
        ] {
            command.extend([host.to_owned(), port.to_owned()]);
        }
        let since = tokio::time::Instant::now();
        loop {
            let reached = shell
                .run(
                    command.clone(),
                    None::<(tokio::io::Empty, u64)>,
                    None,
                    QUICK,
                )
                .await
                .map_err(|e| PodsError::Prepare {
                    pod: shell.pod().to_owned(),
                    source: e.into(),
                })?;
            let reached = String::from_utf8_lossy(&reached).trim().replace('\n', ", ");
            if reached.is_empty() {
                debug!(pod = shell.pod(), waited = ?since.elapsed(), "run pod isolated");
                return Ok(());
            }
            if since.elapsed() > ISOLATION_WAIT {
                return Err(PodsError::Leaking {
                    namespace: self.config.namespace.clone(),
                    reached,
                });
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// Creates the run's pod, then its Secret holding `env`, and waits until the pod runs.
    /// The guard returned deletes both, as does dropping it.
    async fn start(
        &self,
        run: &RunId,
        env: BTreeMap<String, String>,
    ) -> Result<(Shell, place::Cleanup, Pod), PodsError> {
        let name = pod::name(run);
        let post = PostParams::default();
        // Armed before anything exists, should the run end, or this be dropped, on the way.
        let cleanup = place::Cleanup::new(self.api.clone(), self.secrets.clone(), name.clone());
        let created = self.api.create(&post, &pod::pod(run, &self.config)).await?;
        self.secrets
            .create(&post, &pod::secret(&created, run, env))
            .await?;
        debug!(pod = %name, "run pod created");
        let started = self.started(&name).await?;
        let shell = Shell::new(self.api.clone(), name);
        self.isolated(&shell, &started).await?;
        Ok((shell, cleanup, started))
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
            gone(self.api.delete(name, &now).await.map(drop))?;
        }
        for name in secrets
            .items
            .iter()
            .filter_map(|s| s.metadata.name.as_ref())
        {
            gone(self.secrets.delete(name, &now).await.map(drop))?;
        }
        Ok(())
    }

    /// Waits until the pod's container runs, or cannot; returns the pod then.
    async fn started(&self, name: &str) -> Result<Pod, PodsError> {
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
        let pod = pod.ok_or_else(|| not_started("deleted".to_owned()))?;
        match place::failed(&pod) {
            Some(reason) => Err(not_started(reason)),
            None => Ok(pod),
        }
    }
}

/// Whether mise installs the workspace's tools in the pod of the run laid out as `layout`, and
/// gives the engine their environment.
fn installs_tools(layout: &Layout) -> bool {
    layout.tools && host::has_mise_config(&layout.workspace)
}

/// The variables of the run's Secret: its home, then `env`, then the invocation's own, then
/// its credentials, which reach the pod through this Secret alone.
fn secret_env(env: Env, invocation: &Invocation) -> BTreeMap<String, String> {
    std::iter::once(("HOME".to_owned(), pod::HOME.to_owned()))
        .chain(env)
        .chain(invocation.env.iter().cloned())
        .chain(
            invocation
                .secret_env
                .iter()
                .map(|(name, value)| (name.clone(), value.expose().to_owned())),
        )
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
        let (shell, cleanup, _) = Box::pin(self.start(&layout.run, env)).await?;
        upload(&shell, &archive, size)
            .await
            .map_err(|e| prepare(e.into()))?;
        let _ = tokio::fs::remove_file(&archive).await;
        let tools = if installs_tools(layout) {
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
            LONG,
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

    /// A run laid out in `dir`, whose workspace's `mise.toml` sets a variable.
    fn layout_with_mise_env(dir: &Path, tools: bool) -> Layout {
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join("mise.toml"),
            "[env]\nNODE_OPTIONS = \"--require ./x.js\"\n",
        )
        .unwrap();
        Layout {
            run: RunId("r1".into()),
            run_dir: dir.to_owned(),
            origin: dir.join("origin.git"),
            workspace,
            mirrors: None,
            engine_state: dir.join("engine"),
            home: None,
            tools,
        }
    }

    #[test]
    fn runs_no_mise_in_the_pod_of_a_run_without_tools() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout_with_mise_env(dir.path(), false);

        let installs = installs_tools(&layout);

        assert!(!installs);
    }

    #[test]
    fn runs_mise_in_the_pod_of_a_run_with_tools() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout_with_mise_env(dir.path(), true);

        let installs = installs_tools(&layout);

        assert!(installs);
    }

    fn invocation(
        env: Vec<(String, String)>,
        secret_env: Vec<(String, domain::secret::Secret)>,
    ) -> Invocation {
        Invocation {
            program: "pi".into(),
            args: Vec::new(),
            env,
            secret_env,
            stdin: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn puts_the_invocation_s_variables_over_the_runner_s() {
        let env = vec![("PI_OFFLINE".to_owned(), "0".to_owned())];
        let invocation = invocation(vec![("PI_OFFLINE".to_owned(), "1".to_owned())], Vec::new());

        let secret = secret_env(env, &invocation);

        assert_eq!(secret["PI_OFFLINE"], "1");
        assert_eq!(secret["HOME"], "/fournil/home");
    }

    #[test]
    fn puts_the_run_s_credentials_in_its_secret_over_every_other_variable() {
        let env = vec![("ANTHROPIC_API_KEY".to_owned(), "passed".to_owned())];
        let invocation = invocation(
            Vec::new(),
            vec![
                (
                    "ANTHROPIC_API_KEY".to_owned(),
                    domain::secret::Secret::new("sk-ant-run"),
                ),
                (
                    "FOURNIL_BROKER_TOKEN".to_owned(),
                    domain::secret::Secret::new("run-token"),
                ),
            ],
        );

        let secret = secret_env(env, &invocation);

        assert_eq!(
            (
                secret["ANTHROPIC_API_KEY"].as_str(),
                secret["FOURNIL_BROKER_TOKEN"].as_str()
            ),
            ("sk-ant-run", "run-token")
        );
    }
}
