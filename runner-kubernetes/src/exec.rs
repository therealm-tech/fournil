//! Commands fournil runs in a run's pod through the API server's `exec`.

use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Status;
use kube::Api;
use kube::api::{AttachParams, AttachedProcess};
use runner_container::exec::{Attached, BUFFER, Exec, ExecError};
use tracing::debug;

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

/// The connection of a command run in a pod: dropping it cuts the command's streams.
pub struct Connection(AttachedProcess);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One container of a run's pod, where commands run through the API server's `exec`.
#[derive(Clone)]
pub struct PodExec {
    api: Api<Pod>,
    pod: String,
    /// The container of the pod.
    container: &'static str,
}

impl PodExec {
    pub fn new(api: Api<Pod>, pod: String, container: &'static str) -> Self {
        Self {
            api,
            pod,
            container,
        }
    }
}

impl Exec for PodExec {
    type Connection = Connection;

    fn container(&self) -> &str {
        &self.pod
    }

    async fn attach(
        &self,
        command: Vec<String>,
        stdin: bool,
    ) -> Result<Attached<Connection>, ExecError> {
        debug!(pod = %self.pod, container = self.container, program = ?command.first(), "exec");
        let params = AttachParams::default()
            .container(self.container)
            .stdin(stdin)
            .stdout(true)
            .stderr(true)
            .max_stdin_buf_size(BUFFER)
            .max_stdout_buf_size(BUFFER)
            .max_stderr_buf_size(BUFFER);
        let mut process = self
            .api
            .exec(&self.pod, command, &params)
            .await
            .map_err(|e| ExecError::Connect(e.into()))?;
        let missing =
            |stream| ExecError::Io(std::io::Error::other(format!("{stream} is not piped")));
        let stdout = process.stdout().ok_or_else(|| missing("stdout"))?;
        let stderr = process.stderr().ok_or_else(|| missing("stderr"))?;
        let status = process.take_status().ok_or_else(|| missing("status"))?;
        Ok(Attached {
            stdin: process.stdin(),
            stdout,
            stderr,
            exit: tokio::spawn(async move { exit(status.await.as_ref()) }),
            connection: Connection(process),
        })
    }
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
