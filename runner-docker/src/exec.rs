//! Commands fournil runs in a run's container through the Docker Engine API's exec.

use std::time::Duration;

use bollard::Docker;
use bollard::container::LogOutput;
use bollard::exec::{CreateExecOptions, StartExecOptions, StartExecResults};
use futures_util::StreamExt;
use runner_container::exec::{Attached, BUFFER, Exec, ExecError};
use tokio::io::{AsyncWrite, AsyncWriteExt, simplex};
use tokio::task::AbortHandle;
use tracing::debug;

/// How long fournil waits for the engine to report the end of a command whose output ended.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// The connection of a command run in a container: dropping it cuts the command's streams.
pub struct Connection(Vec<AbortHandle>);

impl Drop for Connection {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

/// One run's container, where commands run through the engine's exec.
#[derive(Clone)]
pub struct DockerExec {
    docker: Docker,
    container: String,
}

impl DockerExec {
    #[must_use]
    pub fn new(docker: Docker, container: String) -> Self {
        Self { docker, container }
    }
}

/// Writes `chunk` to `into` while its reader is there; drops it once it is gone.
async fn forward(into: &mut Option<impl AsyncWrite + Unpin>, chunk: &[u8]) {
    if let Some(writer) = into
        && writer.write_all(chunk).await.is_err()
    {
        *into = None;
    }
}

/// The exit code of the exec `id`, once the engine reports its end.
async fn exit_code(docker: &Docker, id: &str) -> Result<i32, String> {
    let since = tokio::time::Instant::now();
    loop {
        let inspected = docker
            .inspect_exec(id)
            .await
            .map_err(|e| format!("cannot read the command's end: {e}"))?;
        if inspected.running != Some(true) {
            return inspected
                .exit_code
                .and_then(|code| i32::try_from(code).ok())
                .ok_or_else(|| "the command's end is unknown".to_owned());
        }
        if since.elapsed() > EXIT_WAIT {
            return Err("the command's output ended, and the command did not".to_owned());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

impl Exec for DockerExec {
    type Connection = Connection;

    fn container(&self) -> &str {
        &self.container
    }

    async fn attach(
        &self,
        command: Vec<String>,
        stdin: bool,
    ) -> Result<Attached<Connection>, ExecError> {
        debug!(container = %self.container, program = ?command.first(), "exec");
        let connect = |e: bollard::errors::Error| ExecError::Connect(e.into());
        let created = self
            .docker
            .create_exec(
                &self.container,
                CreateExecOptions {
                    attach_stdin: Some(stdin),
                    attach_stdout: Some(true),
                    attach_stderr: Some(true),
                    tty: Some(false),
                    privileged: Some(false),
                    cmd: Some(command),
                    ..CreateExecOptions::default()
                },
            )
            .await
            .map_err(connect)?;
        let started = self
            .docker
            .start_exec(&created.id, Some(StartExecOptions::default()))
            .await
            .map_err(connect)?;
        let StartExecResults::Attached { mut output, input } = started else {
            return Err(ExecError::Io(std::io::Error::other(
                "the engine started the command detached",
            )));
        };
        let (stdout, out) = simplex(BUFFER);
        let (stderr, err) = simplex(BUFFER);
        let mut tasks = Vec::new();
        let stdin = if stdin {
            let (mut reader, writer) = simplex(BUFFER);
            let mut input = input;
            let feeding = tokio::spawn(async move {
                let _ = tokio::io::copy(&mut reader, &mut input).await;
            });
            tasks.push(feeding.abort_handle());
            Some(writer)
        } else {
            None
        };
        let (docker, id) = (self.docker.clone(), created.id);
        let exit = tokio::spawn(async move {
            let (mut out, mut err) = (Some(out), Some(err));
            while let Some(chunk) = output.next().await {
                match chunk {
                    Ok(LogOutput::StdOut { message }) => forward(&mut out, &message).await,
                    Ok(LogOutput::StdErr { message }) => forward(&mut err, &message).await,
                    Ok(_) => {}
                    Err(error) => {
                        debug!(%error, "the command's output was cut");
                        break;
                    }
                }
            }
            for writer in [&mut out, &mut err].into_iter().flatten() {
                let _ = writer.shutdown().await;
            }
            exit_code(&docker, &id).await
        });
        tasks.push(exit.abort_handle());
        Ok(Attached {
            stdin,
            stdout,
            stderr,
            exit,
            connection: Connection(tasks),
        })
    }
}
