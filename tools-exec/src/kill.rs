use std::io;

use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

/// The name of the first process of a run's containers.
const FIRST: &str = "fournil-tools";

/// Sends `signal` to every process of the container but its first and this one; none left to
/// signal is no error.
///
/// # Errors
///
/// It runs outside a run's container, where it would signal everything its user runs.
pub fn kill_all(signal: Signal) -> io::Result<()> {
    let first = std::fs::read_to_string("/proc/1/comm").unwrap_or_default();
    if first.trim() != FIRST {
        return Err(io::Error::other("not in a run's container"));
    }
    match kill(Pid::from_raw(-1), signal) {
        Ok(()) | Err(Errno::ESRCH | Errno::EPERM) => Ok(()),
        Err(error) => Err(error.into()),
    }
}
