//! Commands fournil runs in a run's pod through the API server, the pod reaching nothing of
//! fournil's in return: files go in and out on their standard streams.

use std::path::Path;

use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Status;
use kube::Api;
use kube::api::{AttachParams, AttachedProcess};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tracing::debug;

use crate::archive::MAX_BYTES;

/// How much of a stream the pipes between the API server and fournil hold.
const BUFFER: usize = 256 * 1024;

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
    #[error("the pod sent more than {MAX_BYTES} bytes")]
    TooLarge,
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

    /// Runs `command` to its end, its standard input read from `input`; returns its standard
    /// output, of `MAX_BYTES` at most, written to `into` when given and kept otherwise.
    pub async fn run(
        &self,
        command: Vec<String>,
        input: Option<(impl AsyncRead + Unpin, u64)>,
        into: Option<&Path>,
    ) -> Result<Vec<u8>, ExecError> {
        let shown = command.join(" ");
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
            std::io::Result::Ok(())
        };
        let (written, out, err) =
            tokio::join!(writing, collect(stdout, into), collect(stderr, None));
        let status = match status {
            Some(status) => status.await,
            None => None,
        };
        let stderr = err.map(|e| String::from_utf8_lossy(&e).into_owned());
        match exit(status.as_ref()) {
            Ok(0) => {
                written?;
                out
            }
            code => Err(ExecError::Failed {
                command: shown,
                exit: code.map_or_else(|e| e, |c| format!("exit status: {c}")),
                stderr: runner_local::tail(&stderr.unwrap_or_default()),
            }),
        }
    }
}

/// Reads `stream` to its end, into `into` or kept, refusing more than `MAX_BYTES`.
async fn collect(
    stream: Option<impl AsyncRead + Unpin>,
    into: Option<&Path>,
) -> Result<Vec<u8>, ExecError> {
    let Some(stream) = stream else {
        return Ok(Vec::new());
    };
    let mut limited = stream.take(MAX_BYTES + 1);
    let mut kept = Vec::new();
    let read = if let Some(path) = into {
        let mut file = tokio::fs::File::create(path).await?;
        let read = tokio::io::copy(&mut limited, &mut file).await?;
        file.flush().await?;
        read
    } else {
        limited.read_to_end(&mut kept).await? as u64
    };
    if read > MAX_BYTES {
        // Reads the rest, so that the command can end.
        tokio::io::copy(&mut limited.into_inner(), &mut tokio::io::sink()).await?;
        return Err(ExecError::TooLarge);
    }
    Ok(kept)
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
