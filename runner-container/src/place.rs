//! A run's container once it runs: the engine started in it, stopped, its commits and its
//! state brought back to the operator side, the container taken down.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::ports::engine::Invocation;
use domain::run::CommitId;
use runner_local::Git;
use runner_local::host::{self, BundleError, Place, Process, STDERR_LOG, STDOUT_LOG};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader, ReadHalf, SimplexStream};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::archive;
use crate::exec::{Exec, ExecError, LONG, QUICK, Shell};
use crate::paths;

/// How long a killed engine has to report its end.
const KILLED_WAIT: Duration = Duration::from_secs(10);
/// The longest line of the engine's output fournil reads: a longer one ends the run.
const MAX_LINE: u64 = 64 * 1024 * 1024;
/// The first line of a git bundle, of either version.
const BUNDLE_SIGNATURES: [&[u8]; 2] = [b"# v2 git bundle\n", b"# v3 git bundle\n"];
/// The ref the agent's commits are fetched into on the operator side.
const AGENT_REF: &str = "refs/fournil/agent";

/// No standard input for a command.
pub const NO_INPUT: Option<(tokio::io::Empty, u64)> = None;

#[must_use]
pub fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

/// Takes a run's container down: when told to, or when dropped first.
pub trait Cleanup: Send + Sync + 'static {
    fn delete(self) -> impl Future<Output = ()> + Send;
}

/// Installs the tools of the workspace's mise configuration, in the container, with none of
/// the run's variables but its home; returns the environment mise gives them, but for the
/// variables `names` sets already, the workspace's trust included.
///
/// # Errors
///
/// mise fails, or prints something other than its environment.
pub async fn mise(
    shell: &Shell<impl Exec>,
    names: &[String],
) -> Result<Vec<(String, String)>, ExecError> {
    let trust = (
        "MISE_TRUSTED_CONFIG_PATHS".to_owned(),
        paths::WORKSPACE.to_owned(),
    );
    let run = |step: &str| {
        let script = format!(
            "cd {} && exec env -i PATH=\"$PATH\" HOME=\"$HOME\" {}={} MISE_YES=1 mise {step}",
            paths::WORKSPACE,
            trust.0,
            trust.1
        );
        shell.run(strings(&["sh", "-c", &script]), NO_INPUT, None, LONG)
    };
    run("install").await?;
    let json = run("env --json").await?;
    let vars: BTreeMap<String, String> =
        serde_json::from_slice(&json).map_err(|e| ExecError::Io(std::io::Error::other(e)))?;
    debug!(vars = vars.len(), "mise installed in the run's container");
    Ok(vars
        .into_iter()
        .filter(|(name, _)| !names.contains(name))
        .chain([trust])
        .collect())
}

/// A container whose files and tools are ready.
pub struct Ready<E, C> {
    pub shell: Shell<E>,
    pub cleanup: C,
    pub invocation: Invocation,
    /// What mise sets for the workspace's tools.
    pub tools: Vec<(String, String)>,
    pub engine_state: PathBuf,
    pub origin: PathBuf,
    pub run_dir: PathBuf,
}

/// A run's container.
pub struct ContainerPlace<E, C> {
    ready: Ready<E, C>,
}

impl<E: Exec, C: Cleanup> ContainerPlace<E, C> {
    pub(crate) fn new(ready: Ready<E, C>) -> Self {
        Self { ready }
    }

    /// The engine's command: in the workspace, its input from its file, the tools' variables
    /// set; the others come from the container's environment.
    fn command(&self) -> Vec<String> {
        let script = format!("cd {} && exec \"$@\" < {}", paths::WORKSPACE, paths::STDIN);
        let invocation = &self.ready.invocation;
        strings(&["sh", "-c", &script, "sh", "env"])
            .into_iter()
            .chain(self.ready.tools.iter().map(|(k, v)| format!("{k}={v}")))
            .chain([invocation.program.display().to_string()])
            .chain(invocation.args.iter().cloned())
            .collect()
    }

    /// Fetches the bundle the container made of the agent's commits into the operator's copy
    /// of the ticket's repository, which holds the base commit; returns the commit the agent
    /// ended on. Nothing of the agent's runs meanwhile: what it left is killed first.
    async fn fetch_agent_commits(
        &self,
        git: &Git,
        base: &CommitId,
    ) -> Result<CommitId, BundleError> {
        let shell = &self.ready.shell;
        let failed = |e: ExecError| BundleError::Failed(e.to_string());
        kill_all(shell, "KILL").await.map_err(failed)?;
        let head = shell
            .run(
                strings(&["git", "-C", paths::WORKSPACE, "rev-parse", "HEAD"]),
                NO_INPUT,
                None,
                QUICK,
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
                    paths::WORKSPACE,
                    "bundle",
                    "create",
                    "--quiet",
                    paths::BUNDLE,
                    "HEAD",
                    &exclude,
                ]),
                NO_INPUT,
                None,
                LONG,
            )
            .await
            .map_err(failed)?;
        let local = self.ready.run_dir.join("agent.bundle");
        shell
            .run(
                strings(&["cat", paths::BUNDLE]),
                NO_INPUT,
                Some(&local),
                LONG,
            )
            .await
            .map_err(failed)?;
        // `git fetch` reads a file holding `gitdir: <path>` as a repository of the operator's.
        if !is_bundle(&local).await {
            return Err(BundleError::Failed(
                "the container's bundle is not a git bundle".to_owned(),
            ));
        }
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

    /// Copies the engine's state from the container into the run's directory, the output
    /// fournil itself copied kept.
    async fn collect_state(&self) -> Result<usize, String> {
        let archive = self.ready.run_dir.join("engine.tar");
        self.ready
            .shell
            .run(
                strings(&["tar", "-c", "-f", "-", "-C", paths::ENGINE_STATE, "."]),
                NO_INPUT,
                Some(&archive),
                LONG,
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

impl<E: Exec, C: Cleanup> Place for ContainerPlace<E, C> {
    type Process = ContainerProcess<E>;

    async fn spawn(&self) -> std::io::Result<ContainerProcess<E>> {
        let shell = self.ready.shell.clone();
        let attached = shell
            .spawn(self.command())
            .await
            .map_err(std::io::Error::other)?;
        let stderr_log = tokio::fs::File::create(self.ready.engine_state.join(STDERR_LOG)).await?;
        debug!(program = %self.ready.invocation.program.display(), "engine started in its container");
        Ok(ContainerProcess {
            shell,
            connection: attached.connection,
            stdout: BufReader::new(attached.stdout),
            line: Vec::new(),
            exit: attached.exit,
            stderr: tokio::spawn(host::keep_stderr(attached.stderr, stderr_log)),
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
            Err(error) => warn!(%error, "cannot collect the engine's state from its container"),
        }
        self.ready.cleanup.delete().await;
        info!("run container closed");
    }
}

/// The engine, run in its container through an exec.
pub struct ContainerProcess<E: Exec> {
    shell: Shell<E>,
    /// Holds the connection: dropping it ends the engine's streams.
    connection: E::Connection,
    stdout: BufReader<ReadHalf<SimplexStream>>,
    /// The line being read, kept here so that dropping `next_line` halfway loses none of it.
    line: Vec<u8>,
    exit: JoinHandle<Result<i32, String>>,
    stderr: JoinHandle<String>,
}

/// Sends `signal` to every process of the container but its first, which keeps it up: the
/// engine and whatever the agent started, all of them the run's user. Fails only when the
/// container cannot be reached: none left to signal is no failure.
async fn kill_all(shell: &Shell<impl Exec>, signal: &str) -> Result<(), ExecError> {
    let script = format!("kill -s {signal} -1 2>/dev/null; exit 0");
    shell
        .run(strings(&["sh", "-c", &script]), NO_INPUT, None, QUICK)
        .await
        .map(drop)
}

/// Whether the file at `path` starts as a git bundle does.
async fn is_bundle(path: &Path) -> bool {
    let mut start = Vec::new();
    let read = async {
        tokio::fs::File::open(path)
            .await?
            .take(16)
            .read_to_end(&mut start)
            .await
    };
    read.await.is_ok() && BUNDLE_SIGNATURES.contains(&start.as_slice())
}

impl<E: Exec> ContainerProcess<E> {
    async fn signal(&self, signal: &str) {
        if let Err(error) = kill_all(&self.shell, signal).await {
            warn!(%error, signal, "cannot signal the run container's processes");
        }
    }

    async fn finish(self) -> String {
        drop(self.connection);
        let mut stderr = self.stderr;
        if let Ok(kept) = tokio::time::timeout(KILLED_WAIT, &mut stderr).await {
            return kept.unwrap_or_default();
        }
        // A connection dropped mid-stream can leave its pipe open with no writer.
        stderr.abort();
        String::new()
    }
}

impl<E: Exec> Process for ContainerProcess<E> {
    async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        let room = (MAX_LINE + 1).saturating_sub(self.line.len() as u64);
        (&mut self.stdout)
            .take(room)
            .read_until(b'\n', &mut self.line)
            .await?;
        if self.line.is_empty() {
            return Ok(None);
        }
        let mut line = std::mem::take(&mut self.line);
        if line.last() == Some(&b'\n') {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
        } else if line.len() as u64 > MAX_LINE {
            return Err(std::io::Error::other(format!(
                "the engine printed a line longer than {MAX_LINE} bytes"
            )));
        }
        String::from_utf8(line)
            .map(Some)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    async fn stop(mut self, grace: Duration) -> Vec<String> {
        self.signal("TERM").await;
        let exited = tokio::time::timeout(grace, &mut self.exit).await.is_ok();
        if !exited {
            debug!(?grace, "the engine outlived its grace period");
        }
        self.signal("KILL").await;
        // A `JoinHandle` that has returned panics when polled again.
        if !exited {
            let _ = tokio::time::timeout(KILLED_WAIT, &mut self.exit).await;
        }
        let lines = host::drain(&mut self).await;
        self.finish().await;
        lines
    }

    async fn wait(mut self) -> (Result<String, String>, String) {
        let exit = (&mut self.exit)
            .await
            .unwrap_or_else(|e| Err(format!("the engine's end was lost: {e}")));
        self.signal("KILL").await;
        let exit = exit.map(|code| format!("exit status: {code}"));
        (exit, self.finish().await)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;
    use crate::exec::{Attached, pipe};

    /// Runs every command at once, printing nothing.
    #[derive(Clone)]
    struct Silent;

    impl Exec for Silent {
        type Connection = ();

        fn container(&self) -> &'static str {
            "silent"
        }

        fn attach(
            &self,
            _command: Vec<String>,
            _stdin: bool,
        ) -> impl Future<Output = Result<Attached<()>, ExecError>> + Send {
            let (stdout, mut out) = pipe();
            let (stderr, mut err) = pipe();
            let exit = tokio::spawn(async move {
                let _ = out.shutdown().await;
                let _ = err.shutdown().await;
                Ok(0)
            });
            std::future::ready(Ok(Attached {
                stdin: None,
                stdout,
                stderr,
                exit,
                connection: (),
            }))
        }
    }

    #[tokio::test]
    async fn keeps_a_line_whose_read_was_dropped_halfway() {
        let (stdout, mut engine) = pipe();
        let mut process = process(stdout);
        engine.write_all(b"ses").await.unwrap();
        let dropped = tokio::time::timeout(Duration::from_millis(10), process.next_line()).await;
        assert!(dropped.is_err());
        engine.write_all(b"sion\n").await.unwrap();

        let line = process.next_line().await.unwrap();

        assert_eq!(line.as_deref(), Some("session"));
    }

    #[tokio::test]
    async fn returns_the_unread_lines_of_an_engine_that_exits_within_its_grace_period() {
        let (stdout, mut engine) = pipe();
        let process = process(stdout);
        engine.write_all(b"session\n").await.unwrap();
        engine.shutdown().await.unwrap();

        let lines = process.stop(Duration::from_secs(1)).await;

        assert_eq!(lines, ["session"]);
    }

    fn process(stdout: ReadHalf<SimplexStream>) -> ContainerProcess<Silent> {
        ContainerProcess {
            shell: Shell::new(Silent),
            connection: (),
            stdout: BufReader::new(stdout),
            line: Vec::new(),
            exit: tokio::spawn(async { Ok(0) }),
            stderr: tokio::spawn(async { String::new() }),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ends_when_the_engine_s_stderr_never_does() {
        let (stdout, _stdout_writer) = pipe();
        let (mut stderr, _stderr_writer) = pipe();
        let process = ContainerProcess {
            shell: Shell::new(Silent),
            connection: (),
            stdout: BufReader::new(stdout),
            line: Vec::new(),
            exit: tokio::spawn(async { Ok(0) }),
            stderr: tokio::spawn(async move {
                let mut kept = String::new();
                let _ = stderr.read_to_string(&mut kept).await;
                kept
            }),
        };

        let ended = tokio::time::timeout(Duration::from_secs(60), process.wait()).await;

        assert!(ended.is_ok());
    }
}
