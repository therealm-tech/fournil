//! A run's pod once it runs: the engine started in it, stopped, its commits and its state
//! brought back to the operator side, the pod deleted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::ports::engine::Invocation;
use domain::run::CommitId;
use k8s_openapi::api::core::v1::{Pod, Secret};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Status;
use kube::Api;
use kube::api::{AttachedProcess, DeleteParams};
use runner_local::Git;
use runner_local::host::{self, BundleError, Place, Process, STDERR_LOG, STDOUT_LOG};
use tokio::io::{AsyncBufReadExt, BufReader, Lines, ReadHalf, SimplexStream};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::archive;
use crate::exec::{self, ExecError, Shell};
use crate::pod;

/// How long a killed engine has to report its end.
const KILLED_WAIT: Duration = Duration::from_secs(10);
/// Waiting reasons from which a container does not start on its own.
const STUCK: &[&str] = &[
    "ErrImagePull",
    "ImagePullBackOff",
    "InvalidImageName",
    "ErrImageNeverPull",
    "CreateContainerConfigError",
    "CreateContainerError",
];
/// The ref the agent's commits are fetched into on the operator side.
const AGENT_REF: &str = "refs/fournil/agent";

/// No standard input for a command.
const NO_INPUT: Option<(tokio::io::Empty, u64)> = None;

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

pub fn running(pod: &Pod) -> bool {
    pod.status
        .iter()
        .flat_map(|s| s.container_statuses.iter().flatten())
        .any(|c| c.state.as_ref().is_some_and(|s| s.running.is_some()))
}

/// Why the pod's container will not start, once that is sure.
pub fn failed(pod: &Pod) -> Option<String> {
    let status = pod.status.as_ref()?;
    if let Some(phase @ ("Failed" | "Succeeded")) = status.phase.as_deref() {
        return Some(format!(
            "{phase}: {}",
            status.message.clone().unwrap_or_default()
        ));
    }
    status
        .container_statuses
        .iter()
        .flatten()
        .filter_map(|c| c.state.as_ref()?.waiting.as_ref())
        .find(|w| w.reason.as_deref().is_some_and(|r| STUCK.contains(&r)))
        .map(|w| {
            format!(
                "{}: {}",
                w.reason.clone().unwrap_or_default(),
                w.message.clone().unwrap_or_default()
            )
        })
}

/// Installs the tools of the workspace's mise configuration, in the pod, with none of the
/// run's variables but its home; returns the environment mise gives them, but for the
/// variables `names` sets already, the workspace's trust included.
pub async fn mise(shell: &Shell, names: &[String]) -> Result<Vec<(String, String)>, ExecError> {
    let trust = (
        "MISE_TRUSTED_CONFIG_PATHS".to_owned(),
        pod::WORKSPACE.to_owned(),
    );
    let run = |step: &str| {
        let script = format!(
            "cd {} && exec env -i PATH=\"$PATH\" HOME=\"$HOME\" {}={} MISE_YES=1 mise {step}",
            pod::WORKSPACE,
            trust.0,
            trust.1
        );
        shell.run(strings(&["sh", "-c", &script]), NO_INPUT, None)
    };
    run("install").await?;
    let json = run("env --json").await?;
    let vars: BTreeMap<String, String> =
        serde_json::from_slice(&json).map_err(|e| ExecError::Io(std::io::Error::other(e)))?;
    debug!(vars = vars.len(), "mise installed in the run pod");
    Ok(vars
        .into_iter()
        .filter(|(name, _)| !names.contains(name))
        .chain([trust])
        .collect())
}

/// Deletes a run's pod and its Secret: when told to, or when dropped first.
pub struct Cleanup {
    pods: Api<Pod>,
    secrets: Api<Secret>,
    name: String,
    armed: bool,
}

impl Cleanup {
    pub fn new(pods: Api<Pod>, secrets: Api<Secret>, name: String) -> Self {
        Self {
            pods,
            secrets,
            name,
            armed: true,
        }
    }

    async fn delete(mut self) {
        self.armed = false;
        delete(&self.pods, &self.secrets, &self.name).await;
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (pods, secrets, name) = (self.pods.clone(), self.secrets.clone(), self.name.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { delete(&pods, &secrets, &name).await });
        } else {
            warn!(pod = %self.name, "cannot delete the run pod");
        }
    }
}

async fn delete(pods: &Api<Pod>, secrets: &Api<Secret>, name: &str) {
    let now = DeleteParams::default().grace_period(0);
    let gone = |result: Result<_, kube::Error>, kind: &str| match result {
        Ok(()) => {}
        Err(kube::Error::Api(status)) if status.code == 404 => {}
        Err(error) => warn!(%error, kind, name, "cannot delete"),
    };
    gone(pods.delete(name, &now).await.map(|_| ()), "pod");
    gone(secrets.delete(name, &now).await.map(|_| ()), "secret");
    debug!(name, "run pod deleted");
}

/// A pod whose files and tools are ready.
pub struct Ready {
    pub shell: Shell,
    pub cleanup: Cleanup,
    pub invocation: Invocation,
    /// What mise sets for the workspace's tools.
    pub tools: Vec<(String, String)>,
    pub engine_state: PathBuf,
    pub origin: PathBuf,
    pub run_dir: PathBuf,
}

/// A run's pod.
pub struct PodPlace {
    ready: Ready,
}

impl PodPlace {
    pub(crate) fn new(ready: Ready) -> Self {
        Self { ready }
    }

    /// The engine's command: in the workspace, its input from its file, the tools' variables
    /// set; the others come from the run's Secret.
    fn command(&self) -> Vec<String> {
        let script = format!("cd {} && exec \"$@\" < {}", pod::WORKSPACE, pod::STDIN);
        let invocation = &self.ready.invocation;
        strings(&["sh", "-c", &script, "sh", "env"])
            .into_iter()
            .chain(self.ready.tools.iter().map(|(k, v)| format!("{k}={v}")))
            .chain([invocation.program.display().to_string()])
            .chain(invocation.args.iter().cloned())
            .collect()
    }

    /// Fetches the bundle the pod made of the agent's commits into the operator's copy of the
    /// ticket's repository, which holds the base commit; returns the commit the agent ended on.
    async fn fetch_agent_commits(
        &self,
        git: &Git,
        base: &CommitId,
    ) -> Result<CommitId, BundleError> {
        let shell = &self.ready.shell;
        let failed = |e: ExecError| BundleError::Failed(e.to_string());
        let head = shell
            .run(
                strings(&["git", "-C", pod::WORKSPACE, "rev-parse", "HEAD"]),
                NO_INPUT,
                None,
            )
            .await
            .map_err(failed)?;
        if String::from_utf8_lossy(&head).trim() == base.0 {
            return Err(BundleError::NothingCommitted);
        }
        let exclude = format!("^{}", base.0);
        shell
            .run(
                strings(&[
                    "git",
                    "-C",
                    pod::WORKSPACE,
                    "bundle",
                    "create",
                    "--quiet",
                    pod::BUNDLE,
                    "HEAD",
                    &exclude,
                ]),
                NO_INPUT,
                None,
            )
            .await
            .map_err(failed)?;
        let local = self.ready.run_dir.join("agent.bundle");
        shell
            .run(strings(&["cat", pod::BUNDLE]), NO_INPUT, Some(&local))
            .await
            .map_err(failed)?;
        let origin = &self.ready.origin;
        let refspec = format!("+HEAD:{AGENT_REF}");
        git.run(
            origin,
            &[
                "-c",
                "fetch.fsckObjects=true",
                "fetch",
                "--quiet",
                "--no-tags",
                &local.display().to_string(),
                &refspec,
            ],
        )
        .await?;
        let tip = git
            .run(
                origin,
                &["rev-parse", "--verify", &format!("{AGENT_REF}^{{commit}}")],
            )
            .await?;
        Ok(CommitId(tip))
    }

    /// Copies the engine's state from the pod into the artifact store, the output fournil
    /// itself copied kept.
    async fn collect_state(&self) -> Result<usize, String> {
        let archive = self.ready.run_dir.join("engine.tar");
        self.ready
            .shell
            .run(
                strings(&["tar", "-c", "-f", "-", "-C", pod::ENGINE_STATE, "."]),
                NO_INPUT,
                Some(&archive),
            )
            .await
            .map_err(|e| e.to_string())?;
        let into = self.ready.engine_state.clone();
        let files = tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(&archive).map_err(|e| e.to_string())?;
            let unpacked = archive::unpack(file, &into, &[STDOUT_LOG, STDERR_LOG]);
            let _ = std::fs::remove_file(&archive);
            unpacked.map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(files)
    }
}

impl Place for PodPlace {
    type Process = PodProcess;

    async fn spawn(&self) -> std::io::Result<PodProcess> {
        let shell = self.ready.shell.clone();
        let mut process = shell
            .spawn(self.command())
            .await
            .map_err(std::io::Error::other)?;
        let missing = |stream| std::io::Error::other(format!("the engine's {stream} is not piped"));
        let stdout = process.stdout().ok_or_else(|| missing("stdout"))?;
        let stderr = process.stderr().ok_or_else(|| missing("stderr"))?;
        let status = process.take_status().ok_or_else(|| missing("status"))?;
        let stderr_log = tokio::fs::File::create(self.ready.engine_state.join(STDERR_LOG)).await?;
        debug!(program = %self.ready.invocation.program.display(), "engine started in its pod");
        Ok(PodProcess {
            shell,
            process,
            lines: BufReader::new(stdout).lines(),
            status: tokio::spawn(status),
            stderr: tokio::spawn(host::keep_stderr(stderr, stderr_log)),
        })
    }

    async fn bundle(
        &self,
        git: &Git,
        branch: &str,
        base: &CommitId,
        into: &Path,
    ) -> Result<CommitId, BundleError> {
        let tip = self.fetch_agent_commits(git, base).await?;
        host::bundle_commits(git, &self.ready.origin, branch, base, &tip, into).await?;
        Ok(tip)
    }

    async fn close(self) {
        match self.collect_state().await {
            Ok(files) => debug!(files, "engine state collected"),
            Err(error) => warn!(%error, "cannot collect the engine's state from its pod"),
        }
        self.ready.cleanup.delete().await;
        info!("run pod closed");
    }
}

/// The engine, run in its pod through an `exec`.
pub struct PodProcess {
    shell: Shell,
    /// Holds the connection: dropping it ends the engine's streams.
    process: AttachedProcess,
    lines: Lines<BufReader<ReadHalf<SimplexStream>>>,
    status: JoinHandle<Option<Status>>,
    stderr: JoinHandle<String>,
}

impl PodProcess {
    /// Sends `signal` to every process of the pod but its first, which keeps it up: the engine
    /// and whatever the agent started, all of them the run's user.
    async fn signal(&self, signal: &str) {
        let script = format!("kill -s {signal} -1");
        if let Err(error) = self
            .shell
            .run(strings(&["sh", "-c", &script]), NO_INPUT, None)
            .await
        {
            debug!(%error, signal, "cannot signal the run pod's processes");
        }
    }

    async fn finish(self) -> String {
        self.process.abort();
        self.stderr.await.unwrap_or_default()
    }
}

impl Process for PodProcess {
    async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        self.lines.next_line().await
    }

    async fn stop(mut self, grace: Duration) {
        self.signal("TERM").await;
        if tokio::time::timeout(grace, &mut self.status).await.is_err() {
            debug!(?grace, "the engine outlived its grace period");
        }
        self.signal("KILL").await;
        let _ = tokio::time::timeout(KILLED_WAIT, &mut self.status).await;
        self.finish().await;
    }

    async fn wait(mut self) -> (Result<String, String>, String) {
        let status = (&mut self.status).await.ok().flatten();
        self.signal("KILL").await;
        let exit = exec::exit(status.as_ref()).map(|code| format!("exit status: {code}"));
        (exit, self.finish().await)
    }
}
