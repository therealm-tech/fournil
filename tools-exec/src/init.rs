use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use nix::errno::Errno;
use nix::sys::wait::waitpid;
use nix::unistd::Pid;

/// How long a server that ended waits before the next.
const RESTART_WAIT: Duration = Duration::from_millis(100);

/// Keeps a server on `socket` until `deadline`, and reaps every process a command leaves behind.
/// It is apart from the server so that a command, or fournil, killing everything it can in the
/// container ends the server and not the container.
///
/// # Errors
///
/// The server cannot be started.
pub fn init(socket: &Path, deadline: Duration) -> io::Result<()> {
    std::thread::spawn(move || {
        std::thread::sleep(deadline);
        std::process::exit(0);
    });
    let program = std::env::current_exe()?;
    loop {
        let server = Command::new(&program)
            .arg("serve")
            .arg("--socket")
            .arg(socket)
            .spawn()?;
        let server = Pid::from_raw(i32::try_from(server.id()).map_err(io::Error::other)?);
        loop {
            match waitpid(None, None) {
                Ok(ended) if ended.pid() == Some(server) => break,
                Err(Errno::ECHILD) => break,
                _ => {}
            }
        }
        std::thread::sleep(RESTART_WAIT);
    }
}
