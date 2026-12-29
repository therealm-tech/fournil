//! Where the engine runs. The runner lays a run out on the operator side, then a host gives the
//! engine a place of its own to run in: a child process of fournil, or a pod.

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::ports::engine::Invocation;
use domain::ports::{PortError, PortResult};
use domain::run::{CommitId, RunDirs, RunId};
use domain::tools::Tooling;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tracing::debug;

use crate::env::Env;
use crate::git::{Git, GitError};

/// Where the runner copies the engine's standard error, in the engine's state.
pub const STDERR_LOG: &str = "fournil-stderr.log";
/// Where the runner copies the engine's standard output, in the engine's state.
pub const STDOUT_LOG: &str = "fournil-stdout.jsonl";

/// A run as the runner laid it out on the operator side, before its engine starts.
#[derive(Debug, Clone)]
pub struct Layout {
    pub run: RunId,
    /// Holds `origin.git`, the workspace and the mirrors.
    pub run_dir: PathBuf,
    /// The bare copy of the ticket's repository the workspace was cloned from.
    pub origin: PathBuf,
    pub workspace: PathBuf,
    pub mirrors: Option<PathBuf>,
    /// The files the engine asked for already written in it.
    pub engine_state: PathBuf,
    /// The operator's template of the run's home.
    pub home: Option<PathBuf>,
    /// The tooling of the commands the run's agent runs. When unset, it runs none, and nothing of
    /// the repository runs for the run.
    pub tools: Option<Tooling>,
}

/// The variables of a run, over what the host sets itself.
#[derive(Debug, Clone, Default)]
pub struct RunEnv {
    /// The engine's, but for the invocation's own.
    pub engine: Env,
    /// Those of the commands its agent runs, where they run apart from the engine: none is a
    /// credential of the run.
    pub commands: Env,
}

/// Why a run has no place in a host.
#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    /// The tools of the repository, rather than the host, are at fault.
    #[error("the run's tools are unavailable: {0}")]
    ToolsUnavailable(String),
    #[error(transparent)]
    Host(#[from] PortError),
}

impl Layout {
    /// The directories of the layout as an engine on the operator side would see them.
    #[must_use]
    pub fn dirs(&self) -> RunDirs {
        RunDirs {
            workspace: self.workspace.clone(),
            engine_state: self.engine_state.clone(),
            mirrors: self.mirrors.clone().unwrap_or_default(),
            shell: None,
        }
    }
}

/// Why the commits of a run cannot be bundled.
#[derive(Debug, thiserror::Error)]
pub enum BundleError {
    #[error("nothing was committed")]
    NothingCommitted,
    #[error("the commits are not on top of {0}")]
    NotOnBase(CommitId),
    #[error("{0}")]
    Failed(String),
}

impl From<GitError> for BundleError {
    fn from(error: GitError) -> Self {
        Self::Failed(error.to_string())
    }
}

/// Bundles into `into` the commits of `repo` between `base` and `tip`, as the branch `branch`,
/// once `tip` holds commits on top of `base`.
///
/// # Errors
///
/// `tip` is `base`, is not on top of it, or git fails.
pub async fn bundle_commits(
    git: &Git,
    repo: &Path,
    branch: &str,
    base: &CommitId,
    tip: &CommitId,
    into: &Path,
) -> Result<(), BundleError> {
    if tip == base {
        return Err(BundleError::NothingCommitted);
    }
    if !git.is_ancestor(repo, base, tip).await {
        return Err(BundleError::NotOnBase(base.clone()));
    }
    git.bundle(repo, branch, base, tip, into).await?;
    Ok(())
}

/// Where the engines of a runner run.
pub trait Host: Send + Sync + 'static {
    type Place: Place;

    /// The run's directories as the engine sees them, for a run laid out as `layout`.
    fn dirs(&self, layout: &Layout) -> RunDirs;

    /// Readies the place of the run laid out as `layout`, its tools installed when the layout
    /// asks for them, for the engine
    /// `invocation` starts, given the variables of `env` over what the host sets itself and the
    /// invocation's own over them. `git` runs on the operator side.
    fn prepare(
        &self,
        git: &Git,
        layout: &Layout,
        invocation: Invocation,
        env: RunEnv,
    ) -> impl Future<Output = Result<Self::Place, PrepareError>> + Send;

    /// The runs with a place in the host, whichever runner started it.
    fn places(&self) -> impl Future<Output = PortResult<Vec<RunId>>> + Send;

    /// Takes down the place of a run whose runner is gone; one already gone is no error.
    fn discard(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;
}

/// One run's place in a host.
pub trait Place: Send + Sync {
    type Process: Process;

    /// Starts the engine of the invocation the place was prepared for.
    fn spawn(&self) -> impl Future<Output = io::Result<Self::Process>> + Send;

    /// Bundles into `into`, on the operator side, the commits on top of `base` the engine left
    /// on its workspace's `HEAD`, as the branch `branch`; returns their tip. `git` runs on the
    /// operator side, without the configuration of fournil's account.
    fn bundle(
        &self,
        git: &Git,
        branch: &str,
        base: &CommitId,
        into: &Path,
    ) -> impl Future<Output = Result<CommitId, BundleError>> + Send;

    /// Leaves the engine's state in the layout's directory, and takes the place down.
    fn close(self) -> impl Future<Output = ()> + Send;
}

/// An engine started in a place.
pub trait Process: Send {
    /// The next line of the engine's standard output; `None` once it is closed.
    fn next_line(&mut self) -> impl Future<Output = io::Result<Option<String>>> + Send;

    /// Asks the engine and whatever it started to stop, and kills them once `grace` has passed.
    /// Returns the lines of its standard output not read yet, as [`drain`] reads them.
    fn stop(self, grace: Duration) -> impl Future<Output = Vec<String>> + Send;

    /// Waits for the engine to exit, then stops what it left behind. Returns how it exited, or
    /// why that is unknown, and the end of its standard error.
    fn wait(self) -> impl Future<Output = (Result<String, String>, String)> + Send;
}

/// How long the output of a killed engine is read: a process that escaped it can hold it open.
const DRAIN_WAIT: Duration = Duration::from_secs(1);
/// The most such a process can make the runner keep, in whole lines and what holding each takes.
const DRAIN_BYTES: usize = 8 * 1024 * 1024;

/// Reads the lines left in the output of a killed engine: what it printed before it was
/// stopped, the runner may not have read yet.
pub async fn drain(process: &mut impl Process) -> Vec<String> {
    let mut lines = Vec::new();
    let mut read = 0;
    let reading = async {
        while read < DRAIN_BYTES
            && let Ok(Some(line)) = process.next_line().await
        {
            read += line.len() + size_of::<String>();
            lines.push(line);
        }
    };
    if tokio::time::timeout(DRAIN_WAIT, reading).await.is_err() {
        debug!("the stopped engine's output is still open, left unread");
    }
    lines
}

/// The most of each of the engine's outputs a run's state keeps: past it, the rest is read and
/// dropped, so that an engine cannot fill the disk.
pub const MAX_LOG_BYTES: u64 = 256 * 1024 * 1024;

/// Copies `stderr` into `log` as it comes, up to `MAX_LOG_BYTES`, and returns its end once it is
/// closed.
pub async fn keep_stderr(mut stderr: impl AsyncRead + Unpin, mut log: tokio::fs::File) -> String {
    let mut all = Vec::new();
    let mut chunk = [0; 8192];
    let mut logged = 0;
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if logged < MAX_LOG_BYTES {
                    let _ = log.write_all(&chunk[..n]).await;
                    logged += n as u64;
                }
                all.extend_from_slice(&chunk[..n]);
                let excess = all.len().saturating_sub(crate::TAIL_BYTES * 2);
                all.drain(..excess);
            }
        }
    }
    crate::tail(&String::from_utf8_lossy(&all))
}
