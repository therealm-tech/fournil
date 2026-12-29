use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use rustix::io::Errno;
use rustix::process::{WaitOptions, wait};

/// How long a server that ended waits before the next, twice as long each time it ends early.
const RESTART_WAIT: Duration = Duration::from_millis(100);
/// Less than a client waits for a server to listen.
const LONGEST_WAIT: Duration = Duration::from_secs(2);
/// How long a server has to run for the next to start soon.
const SETTLED: Duration = Duration::from_secs(10);

/// Keeps a server on `socket` until `deadline`, and reaps every process a command leaves behind.
/// It is apart from the server so that a command, or fournil, killing everything it can in the
/// container ends the server and not the container. It ignores SIGTERM, as the first process of
/// a container does unless it asks for it: a command could end the container with it.
///
/// # Errors
///
/// The path of this program is unknown.
pub fn init(socket: &Path, deadline: Duration) -> io::Result<()> {
    end_at(deadline)?;
    let program = std::env::current_exe()?;
    let mut restart = RESTART_WAIT;
    loop {
        let since = Instant::now();
        let server = Command::new(&program)
            .arg("serve")
            .arg("--socket")
            .arg(socket)
            .spawn();
        match server {
            Ok(server) => reap_until(server.id()),
            // A container out of processes: ending would take it down with the run.
            Err(error) => eprintln!("cannot start the server: {error}"),
        }
        // The commands of a server that ended were reported as cut short: none goes on.
        if std::process::id() == 1 {
            let _ = kill(Pid::from_raw(-1), Signal::SIGKILL);
        }
        restart = if since.elapsed() > SETTLED {
            RESTART_WAIT
        } else {
            (restart * 2).min(LONGEST_WAIT)
        };
        std::thread::sleep(restart);
        // The dead count as processes until they are reaped: those of a container out of them would
        // keep the next server from starting.
        while let Ok(Some(_)) = wait(WaitOptions::NOHANG) {}
    }
}

/// Reaps the processes that end until `server` does.
fn reap_until(server: u32) {
    loop {
        match wait(WaitOptions::empty()) {
            Ok(Some((ended, _))) if u32::try_from(ended.as_raw_nonzero().get()) == Ok(server) => {
                return;
            }
            Err(Errno::CHILD) => return,
            _ => {}
        }
    }
}

/// Keeps the engine's container up until `deadline`, and reaps every process left there.
///
/// # Errors
///
/// The deadline cannot be kept.
pub fn hold(deadline: Duration) -> io::Result<()> {
    end_at(deadline)?;
    loop {
        if matches!(wait(WaitOptions::empty()), Err(Errno::CHILD)) {
            std::thread::sleep(RESTART_WAIT);
        }
    }
}

fn end_at(deadline: Duration) -> io::Result<()> {
    std::thread::Builder::new().spawn(move || {
        std::thread::sleep(deadline);
        std::process::exit(0);
    })?;
    Ok(())
}
