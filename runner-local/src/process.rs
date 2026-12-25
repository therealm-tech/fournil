//! The engine as a child process: started in a process group of its own, so that stopping it
//! stops whatever the agent started too.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use domain::ports::engine::Invocation;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::env::Env;
use crate::host::{self, STDERR_LOG};

pub struct EngineProcess {
    child: Child,
    group: Option<Pid>,
    lines: Lines<BufReader<ChildStdout>>,
    stderr: JoinHandle<String>,
}

impl EngineProcess {
    pub async fn spawn(
        invocation: Invocation,
        env: Env,
        workspace: &Path,
        engine_state: &Path,
    ) -> std::io::Result<Self> {
        let mut child = Command::new(&invocation.program)
            .args(&invocation.args)
            .env_clear()
            .envs(env)
            .envs(
                invocation
                    .secret_env
                    .iter()
                    .map(|(name, value)| (name, value.expose())),
            )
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
        let stderr_log = tokio::fs::File::create(engine_state.join(STDERR_LOG)).await?;
        debug!(program = %invocation.program.display(), ?group, "engine started");
        Ok(Self {
            child,
            group,
            lines: BufReader::new(stdout).lines(),
            stderr: tokio::spawn(host::keep_stderr(stderr, stderr_log)),
        })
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
}

impl host::Process for EngineProcess {
    async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        self.lines.next_line().await
    }

    async fn wait(mut self) -> (Result<String, String>, String) {
        let status = self.child.wait().await;
        self.signal(Signal::SIGKILL);
        (
            status.map(|s| s.to_string()).map_err(|e| e.to_string()),
            self.stderr.await.unwrap_or_default(),
        )
    }

    async fn stop(mut self, grace: Duration) -> Vec<String> {
        self.signal(Signal::SIGTERM);
        if tokio::time::timeout(grace, self.child.wait())
            .await
            .is_err()
        {
            debug!(?grace, "the engine outlived its grace period");
        }
        self.signal(Signal::SIGKILL);
        let _ = self.child.wait().await;
        let lines = host::drain(&mut self).await;
        let _ = self.stderr.await;
        lines
    }
}

fn missing(stream: &str) -> std::io::Error {
    std::io::Error::other(format!("the engine's {stream} is not piped"))
}
