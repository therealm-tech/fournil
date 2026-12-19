//! The engine as a child process: started in a process group of its own, so that stopping it
//! stops whatever the agent started too.

use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use domain::ports::engine::Invocation;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::env::Env;

/// Where the runner copies the engine's two output streams, in the engine's state.
const STDOUT_LOG: &str = "fournil-stdout.jsonl";
const STDERR_LOG: &str = "fournil-stderr.log";

pub struct EngineProcess {
    child: Child,
    group: Option<Pid>,
    pub lines: Lines<BufReader<ChildStdout>>,
    stdout_log: tokio::fs::File,
    stderr: JoinHandle<String>,
}

impl EngineProcess {
    pub async fn spawn(
        invocation: Invocation,
        env: Env,
        workspace: &Path,
        engine_state: &Path,
    ) -> std::io::Result<Self> {
        for (path, content) in &invocation.files {
            tokio::fs::write(engine_state.join(path), content).await?;
        }
        let mut child = Command::new(&invocation.program)
            .args(&invocation.args)
            .env_clear()
            .envs(env)
            .envs(invocation.env)
            .current_dir(workspace)
            .stdin(if invocation.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()?;
        let group = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .map(Pid::from_raw);
        if let (Some(mut stdin), Some(text)) = (child.stdin.take(), invocation.stdin) {
            tokio::spawn(async move {
                if let Err(error) = stdin.write_all(text.as_bytes()).await {
                    warn!(%error, "the engine did not read its input");
                }
            });
        }
        let stdout = child.stdout.take().ok_or_else(|| missing("stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| missing("stderr"))?;
        let stdout_log = tokio::fs::File::create(engine_state.join(STDOUT_LOG)).await?;
        let stderr_log = tokio::fs::File::create(engine_state.join(STDERR_LOG)).await?;
        debug!(program = %invocation.program.display(), ?group, "engine started");
        Ok(Self {
            child,
            group,
            lines: BufReader::new(stdout).lines(),
            stdout_log,
            stderr: tokio::spawn(keep_stderr(stderr, stderr_log)),
        })
    }

    pub async fn log_line(&mut self, line: &str) {
        let written = async {
            self.stdout_log.write_all(line.as_bytes()).await?;
            self.stdout_log.write_all(b"\n").await
        };
        if let Err(error) = written.await {
            warn!(%error, "cannot keep the engine's output");
        }
    }

    fn signal(&self, signal: Signal) {
        if let Some(group) = self.group {
            // ESRCH: the whole group has already exited.
            if let Err(error) = killpg(group, signal)
                && error != nix::errno::Errno::ESRCH
            {
                warn!(%error, ?signal, "cannot signal the engine");
            }
        }
    }

    /// Waits for the engine to exit, then stops what it left behind. Returns its status and
    /// the end of its standard error.
    pub async fn wait(mut self) -> (std::io::Result<ExitStatus>, String) {
        let status = self.child.wait().await;
        self.signal(Signal::SIGKILL);
        (status, self.stderr.await.unwrap_or_default())
    }

    /// Asks the whole group to stop, and kills it once `grace` has passed.
    pub async fn stop(mut self, grace: Duration) -> String {
        self.signal(Signal::SIGTERM);
        if tokio::time::timeout(grace, self.child.wait())
            .await
            .is_err()
        {
            debug!(?grace, "the engine outlived its grace period");
        }
        self.signal(Signal::SIGKILL);
        let _ = self.child.wait().await;
        self.stderr.await.unwrap_or_default()
    }
}

fn missing(stream: &str) -> std::io::Error {
    std::io::Error::other(format!("the engine's {stream} is not piped"))
}

async fn keep_stderr(mut stderr: tokio::process::ChildStderr, mut log: tokio::fs::File) -> String {
    let mut all = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let _ = log.write_all(&chunk[..n]).await;
                all.extend_from_slice(&chunk[..n]);
                let excess = all.len().saturating_sub(crate::TAIL_BYTES * 2);
                all.drain(..excess);
            }
        }
    }
    crate::tail(&String::from_utf8_lossy(&all))
}
