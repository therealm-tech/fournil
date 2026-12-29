use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::protocol::{Frame, Request};

/// The status of a command the server did not run to its end.
pub const UNAVAILABLE: u8 = 125;
/// How long the server may take to listen: it starts beside the engine, and again when a command
/// kills it.
const LISTEN_WAIT: Duration = Duration::from_secs(5);

fn connect(socket: &Path) -> io::Result<UnixStream> {
    let since = Instant::now();
    loop {
        match UnixStream::connect(socket) {
            Err(error)
                if since.elapsed() < LISTEN_WAIT
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            connected => return connected,
        }
    }
}

fn forward(socket: &Path, command: &str) -> io::Result<u8> {
    let mut server = connect(socket)?;
    Request {
        directory: std::env::current_dir()?.into_os_string().into_vec(),
        command: command.as_bytes().to_vec(),
    }
    .write(&mut server)?;
    loop {
        let frame = Frame::read(&mut server).map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => io::Error::other("its server stopped"),
            _ => error,
        })?;
        match frame {
            Frame::Stdout(output) => {
                let mut stdout = io::stdout().lock();
                stdout.write_all(&output)?;
                stdout.flush()?;
            }
            Frame::Stderr(output) => io::stderr().lock().write_all(&output)?,
            Frame::Exited(status) => return Ok(status),
            Frame::Refused(reason) => {
                let reason = std::ffi::OsStr::from_bytes(&reason).display().to_string();
                return Err(io::Error::other(reason));
            }
        }
    }
}

/// Has the server at `socket` run `command` in the current directory, prints what it prints, and
/// returns its status. The server kills the command when this process ends first.
#[must_use]
pub fn run(socket: &Path, command: &str) -> u8 {
    forward(socket, command).unwrap_or_else(|error| {
        let _ = writeln!(
            io::stderr(),
            "fournil: the tools container did not run the command to its end: {error}"
        );
        UNAVAILABLE
    })
}
