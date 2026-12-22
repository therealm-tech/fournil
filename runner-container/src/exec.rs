//! Commands fournil runs in a run's container through its orchestrator's API, the container
//! reaching nothing of fournil's in return: files go in and out on their standard streams.

use std::future::Future;
use std::path::Path;
use std::time::Duration;

use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWriteExt, ReadHalf, SimplexStream, WriteHalf, split,
};
use tokio::task::JoinHandle;
use tracing::debug;

use crate::archive::MAX_BYTES;

/// How much of a stream the pipes between the orchestrator and fournil hold.
pub const BUFFER: usize = 256 * 1024;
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
    #[error("cannot reach the run's container: {0}")]
    Connect(#[source] Box<dyn std::error::Error + Send + Sync>),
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

/// A command started in a run's container.
///
/// Its outputs end once their writer is shut down: dropping a `WriteHalf` alone does not end
/// the `ReadHalf` it was split from.
pub struct Attached<C> {
    pub stdin: Option<WriteHalf<SimplexStream>>,
    pub stdout: ReadHalf<SimplexStream>,
    pub stderr: ReadHalf<SimplexStream>,
    /// The command's exit code once it ends, or why it is unknown.
    pub exit: JoinHandle<Result<i32, String>>,
    /// Holds the connection to the command: dropping it ends its streams.
    pub connection: C,
}

/// A pipe holding up to [`BUFFER`] bytes, for one of a command's streams.
///
/// Not `tokio_util::io::simplex`, which tokio recommends over a split `SimplexStream`: its
/// types are not the ones `kube` hands out, and dropping its writer ends the stream, which
/// would close a command's stdin once its input is written.
#[must_use]
pub fn pipe() -> (ReadHalf<SimplexStream>, WriteHalf<SimplexStream>) {
    split(SimplexStream::new_unsplit(BUFFER))
}

/// How fournil starts commands in one run's container.
pub trait Exec: Clone + Send + Sync + 'static {
    type Connection: Send + Sync + 'static;

    /// The container's name, for logs and errors.
    fn container(&self) -> &str;

    /// Starts `command` as the run's user, its two outputs piped, its standard input too when
    /// `stdin`.
    fn attach(
        &self,
        command: Vec<String>,
        stdin: bool,
    ) -> impl Future<Output = Result<Attached<Self::Connection>, ExecError>> + Send;
}

/// One run's container, where commands run as the agent.
#[derive(Clone)]
pub struct Shell<E> {
    exec: E,
}

impl<E: Exec> Shell<E> {
    pub fn new(exec: E) -> Self {
        Self { exec }
    }

    pub fn container(&self) -> &str {
        self.exec.container()
    }

    /// Starts `command`, its standard input closed, its two outputs piped.
    ///
    /// # Errors
    ///
    /// The container cannot be reached.
    pub async fn spawn(&self, command: Vec<String>) -> Result<Attached<E::Connection>, ExecError> {
        debug!(container = %self.container(), program = ?command.first(), "exec");
        self.exec.attach(command, false).await
    }

    /// Runs `command` to its end, within `deadline`, its standard input read from `input`;
    /// returns its standard output, written to `into` when given and kept otherwise. A command
    /// that prints too much or takes too long is cut off, its connection dropped.
    ///
    /// # Errors
    ///
    /// The container cannot be reached, or the command fails, prints too much or takes too
    /// long.
    pub async fn run(
        &self,
        command: Vec<String>,
        input: Option<(impl AsyncRead + Unpin + Send, u64)>,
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
        input: Option<(impl AsyncRead + Unpin + Send, u64)>,
        into: Option<&Path>,
    ) -> Result<Vec<u8>, ExecError> {
        let Attached {
            stdin,
            stdout,
            stderr,
            exit,
            connection,
        } = self.exec.attach(command, input.is_some()).await?;
        let writing = async {
            if let (Some((mut input, size)), Some(mut stdin)) = (input, stdin) {
                // Leaves stdin open: closing it takes the v5 protocol of Kubernetes' exec, and
                // an older one closes the whole connection instead. The command reads `size`
                // bytes and no more.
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
        let code = exit
            .await
            .unwrap_or_else(|e| Err(format!("the command's end was lost: {e}")));
        drop(connection);
        match code {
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
    stream: impl AsyncRead + Unpin,
    into: Option<&Path>,
    limit: u64,
) -> std::io::Result<Option<Vec<u8>>> {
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
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A container whose every command prints `stdout` and `stderr`, reads its input into
    /// `received`, and exits with `code`.
    #[derive(Clone)]
    struct Fake {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        code: i32,
        received: Arc<Mutex<Vec<u8>>>,
    }

    impl Fake {
        fn printing(stdout: &[u8], code: i32) -> Self {
            Self {
                stdout: stdout.to_vec(),
                stderr: b"oops\n".to_vec(),
                code,
                received: Arc::default(),
            }
        }
    }

    impl Exec for Fake {
        type Connection = ();

        fn container(&self) -> &'static str {
            "fake"
        }

        fn attach(
            &self,
            _command: Vec<String>,
            stdin: bool,
        ) -> impl Future<Output = Result<Attached<()>, ExecError>> + Send {
            let (stdout, mut out) = pipe();
            let (stderr, mut err) = pipe();
            let (mut input, writer) = pipe();
            let (printed, errors, code) = (self.stdout.clone(), self.stderr.clone(), self.code);
            let received = self.received.clone();
            let exit = tokio::spawn(async move {
                if stdin {
                    let mut buffer = vec![0; 3];
                    input.read_exact(&mut buffer).await.unwrap();
                    received.lock().unwrap().extend(buffer);
                }
                out.write_all(&printed).await.unwrap();
                out.shutdown().await.unwrap();
                err.write_all(&errors).await.unwrap();
                err.shutdown().await.unwrap();
                Ok(code)
            });
            std::future::ready(Ok(Attached {
                stdin: stdin.then_some(writer),
                stdout,
                stderr,
                exit,
                connection: (),
            }))
        }
    }

    const NO_INPUT: Option<(tokio::io::Empty, u64)> = None;

    fn command() -> Vec<String> {
        vec!["true".to_owned()]
    }

    #[tokio::test(start_paused = true)]
    async fn keeps_a_pipe_open_once_its_writer_is_dropped() {
        let (mut reader, writer) = pipe();

        drop(writer);
        let read = tokio::time::timeout(QUICK, reader.read_u8()).await;

        assert!(read.is_err(), "{read:?}");
    }

    #[tokio::test]
    async fn returns_what_a_command_printed() {
        let shell = Shell::new(Fake::printing(b"hello", 0));

        let out = shell.run(command(), NO_INPUT, None, QUICK).await.unwrap();

        assert_eq!(out, b"hello");
    }

    #[tokio::test]
    async fn reports_a_failing_command_s_exit_and_error_output() {
        let shell = Shell::new(Fake::printing(b"", 3));

        let result = shell.run(command(), NO_INPUT, None, QUICK).await;

        assert!(
            matches!(&result, Err(ExecError::Failed { exit, stderr, .. })
                if exit == "exit status: 3" && stderr == "oops"),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn cuts_off_a_command_that_prints_too_much() {
        let shell = Shell::new(Fake::printing(&vec![b'x'; 17 * 1024 * 1024], 0));

        let result = shell.run(command(), NO_INPUT, None, QUICK).await;

        assert!(
            matches!(result, Err(ExecError::TooLarge { .. })),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn sends_the_input_s_announced_size_and_no_more() {
        let fake = Fake::printing(b"", 0);
        let shell = Shell::new(fake.clone());

        shell
            .run(command(), Some((&b"abcdef"[..], 3)), None, QUICK)
            .await
            .unwrap();

        assert_eq!(*fake.received.lock().unwrap(), b"abc");
    }

    #[tokio::test]
    async fn writes_the_output_to_a_file_when_given_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("out");
        let shell = Shell::new(Fake::printing(b"bundle", 0));

        shell
            .run(command(), NO_INPUT, Some(&file), QUICK)
            .await
            .unwrap();

        assert_eq!(std::fs::read(&file).unwrap(), b"bundle");
    }
}
