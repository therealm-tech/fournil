//! Commands fournil runs in a run's pod through the API server, the pod reaching nothing of
//! fournil's in return: files go in and out on their standard streams.

use std::path::Path;
use std::time::Duration;

use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Status;
use kube::Api;
use kube::api::{AttachParams, AttachedProcess};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tracing::debug;

use crate::archive::MAX_BYTES;

/// How much of a stream the pipes between the API server and fournil hold.
const BUFFER: usize = 256 * 1024;
/// The most of a command's output fournil keeps in memory, when it goes to no file.
const KEPT_BYTES: u64 = 16 * 1024 * 1024;
/// The most of a command's standard error fournil reads.
const STDERR_BYTES: u64 = 1024 * 1024;

/// How long a command that only looks or signals may take.
pub const QUICK: Duration = Duration::from_mins(1);
/// How long a command that copies a run's files in or out, or installs its tools, may take.
pub const LONG: Duration = Duration::from_mins(30);

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    #[error("cannot reach the run's pod: {0}")]
    Connect(#[from] kube::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("`{command}` failed ({exit}): {stderr}")]
    Failed {
        command: String,
        exit: String,
        stderr: String,
    },
    #[error("`{command}` printed more than {limit} bytes")]
    TooLarge { command: String, limit: u64 },
    #[error("`{command}` took more than {after:?}")]
    TimedOut { command: String, after: Duration },
}

/// How a command ended: its exit code, or why it is unknown.
pub fn exit(status: Option<&Status>) -> Result<i32, String> {
    let Some(status) = status else {
        return Err("the connection to the pod was lost".to_owned());
    };
    if status.status.as_deref() == Some("Success") {
        return Ok(0);
    }
    status
        .details
        .iter()
        .flat_map(|d| d.causes.iter().flatten())
        .find(|c| c.reason.as_deref() == Some("ExitCode"))
        .and_then(|c| c.message.as_deref()?.parse().ok())
        .ok_or_else(|| status.message.clone().unwrap_or_default())
}

/// One run's pod, where commands run as the agent.
#[derive(Clone)]
pub struct Shell {
    api: Api<Pod>,
    pod: String,
}

impl Shell {
    pub fn new(api: Api<Pod>, pod: String) -> Self {
        Self { api, pod }
    }

    pub fn pod(&self) -> &str {
        &self.pod
    }

    /// Starts `command`, its standard input closed, its two outputs piped.
    pub async fn spawn(&self, command: Vec<String>) -> Result<AttachedProcess, ExecError> {
        debug!(pod = %self.pod, program = ?command.first(), "exec");
        let params = AttachParams::default()
            .stdin(false)
            .stdout(true)
            .stderr(true)
            .max_stdout_buf_size(BUFFER)
            .max_stderr_buf_size(BUFFER);
        Ok(self.api.exec(&self.pod, command, &params).await?)
    }

    /// Runs `command` to its end, within `deadline`, its standard input read from `input`;
    /// returns its standard output, written to `into` when given and kept otherwise. A command
    /// that prints too much or takes too long is cut off, its connection dropped.
    pub async fn run(
        &self,
        command: Vec<String>,
        input: Option<(impl AsyncRead + Unpin, u64)>,
        into: Option<&Path>,
        deadline: Duration,
    ) -> Result<Vec<u8>, ExecError> {
        let shown = command.join(" ");
        tokio::time::timeout(deadline, self.run_to_end(command, &shown, input, into))
            .await
            .unwrap_or(Err(ExecError::TimedOut {
                command: shown,
                after: deadline,
            }))
    }

    async fn run_to_end(
        &self,
        command: Vec<String>,
        shown: &str,
        input: Option<(impl AsyncRead + Unpin, u64)>,
        into: Option<&Path>,
    ) -> Result<Vec<u8>, ExecError> {
        let params = AttachParams::default()
            .stdin(input.is_some())
            .stdout(true)
            .stderr(true)
            .max_stdin_buf_size(BUFFER)
            .max_stdout_buf_size(BUFFER)
            .max_stderr_buf_size(BUFFER);
        let mut process = self.api.exec(&self.pod, command, &params).await?;
        let status = process.take_status();
        let stdin = process.stdin();
        let stdout = process.stdout();
        let stderr = process.stderr();
        let writing = async {
            if let (Some((mut input, size)), Some(mut stdin)) = (input, stdin) {
                // Leaves stdin open: closing it takes the v5 protocol, and an older one closes
                // the whole connection instead. The command reads `size` bytes and no more.
                tokio::io::copy(&mut (&mut input).take(size), &mut stdin).await?;
                stdin.flush().await?;
            }
            Ok::<(), ExecError>(())
        };
        let too_large = |limit| ExecError::TooLarge {
            command: shown.to_owned(),
            limit,
        };
        let out_limit = if into.is_some() {
            MAX_BYTES
        } else {
            KEPT_BYTES
        };
        let out = async {
            collect(stdout, into, out_limit)
                .await?
                .ok_or_else(|| too_large(out_limit))
        };
        let err = async {
            collect(stderr, None, STDERR_BYTES)
                .await?
                .ok_or_else(|| too_large(STDERR_BYTES))
        };
        // The first error returns, and dropping the connection cuts the command off.
        let ((), out, err) = tokio::try_join!(writing, out, err)?;
        let status = match status {
            Some(status) => status.await,
            None => None,
        };
        match exit(status.as_ref()) {
            Ok(0) => Ok(out),
            code => Err(ExecError::Failed {
                command: shown.to_owned(),
                exit: code.map_or_else(|e| e, |c| format!("exit status: {c}")),
                stderr: runner_local::tail(&String::from_utf8_lossy(&err)),
            }),
        }
    }
}

/// Reads `stream` to its end, into `into` or kept; `None` once it holds more than `limit`
/// bytes, of which it reads no more.
async fn collect(
    stream: Option<impl AsyncRead + Unpin>,
    into: Option<&Path>,
    limit: u64,
) -> std::io::Result<Option<Vec<u8>>> {
    let Some(stream) = stream else {
        return Ok(Some(Vec::new()));
    };
    let mut limited = stream.take(limit + 1);
    let mut kept = Vec::new();
    let read = if let Some(path) = into {
        let mut file = tokio::fs::File::create(path).await?;
        let read = tokio::io::copy(&mut limited, &mut file).await?;
        file.flush().await?;
        read
    } else {
        limited.read_to_end(&mut kept).await? as u64
    };
    Ok((read <= limit).then_some(kept))
}

#[cfg(test)]
mod tests {
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::{StatusCause, StatusDetails};

    use super::*;

    #[test]
    fn reads_success_as_exit_code_zero() {
        let status = Status {
            status: Some("Success".into()),
            ..Status::default()
        };

        let code = exit(Some(&status));

        assert_eq!(code, Ok(0));
    }

    #[test]
    fn reads_the_exit_code_of_a_failure() {
        let status = Status {
            status: Some("Failure".into()),
            message: Some("command terminated with non-zero exit code".into()),
            details: Some(StatusDetails {
                causes: Some(vec![StatusCause {
                    reason: Some("ExitCode".into()),
                    message: Some("3".into()),
                    ..StatusCause::default()
                }]),
                ..StatusDetails::default()
            }),
            ..Status::default()
        };

        let code = exit(Some(&status));

        assert_eq!(code, Ok(3));
    }

    #[test]
    fn reports_a_lost_connection() {
        let code = exit(None);

        assert!(code.is_err());
    }
}
