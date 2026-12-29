use std::ffi::OsString;
use std::io::{self, Read};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use rustix::io::Errno;
use rustix::process::{self, WaitId, WaitIdOptions};

use crate::protocol::{Frame, MAX_CHUNK, Request};

/// How long the output of a command that exited may stay silent before it is taken for over:
/// what it left in the background can hold it open for good.
const QUIET: Duration = Duration::from_millis(100);
/// How long a client may take to send its command.
const REQUEST_WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    /// The client is gone: nothing more goes to it.
    closed: bool,
    /// The command itself ended, whatever it left behind.
    exited: bool,
    /// How many of the command's two outputs are over.
    over: u8,
    /// The client is being told the command's status.
    answered: bool,
}

/// A command and its client.
struct Session {
    client: Arc<UnixStream>,
    state: Mutex<State>,
    changed: Condvar,
}

impl Session {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends `frame` unless the client is done with. It holds no lock on the state meanwhile, or
    /// a client that stopped reading could not be told apart from one that left.
    fn send(&self, frame: &Frame) {
        if self.state().closed {
            return;
        }
        if frame.write(&mut &*self.client).is_err() {
            self.state().closed = true;
        }
    }
}

/// Whether `from` has something to read, or ended, within [`QUIET`].
fn readable(from: &impl AsFd) -> bool {
    let mut polled = [PollFd::new(from.as_fd(), PollFlags::POLLIN)];
    let quiet = PollTimeout::try_from(QUIET).unwrap_or(PollTimeout::MAX);
    // An error is for the read that follows to tell.
    poll(&mut polled, quiet) != Ok(0)
}

/// Copies one output of the command to the client until it closes. It is over once it closed, or
/// once it had nothing to read for a while after the command ended: told here and not by whoever
/// waits for it, who could not tell silence from a client slow to read or a thread slow to run.
/// Reading goes on past that: what the command left in the background would die of a closed pipe.
fn copy(
    session: &Session,
    sending: &Mutex<()>,
    mut from: impl Read + AsFd,
    frame: fn(Vec<u8>) -> Frame,
) {
    let mut over = false;
    let end = || {
        session.state().over += 1;
        session.changed.notify_all();
    };
    let mut chunk = vec![0; MAX_CHUNK];
    loop {
        let exited = session.state().exited;
        if !over && !readable(&from) {
            if exited {
                over = true;
                end();
            }
            continue;
        }
        match from.read(&mut chunk) {
            Ok(read @ 1..) => {
                let _turn = sending.lock().unwrap_or_else(PoisonError::into_inner);
                session.send(&frame(chunk[..read].to_vec()));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            _ => break,
        }
    }
    if !over {
        end();
    }
}

/// Kills the command's whole group once its client leaves before it is told the status: how an
/// engine stops a command, and what it left in the background, is to kill the process it takes
/// for its shell.
fn kill_when_abandoned(session: &Session, group: Pid) {
    let mut unexpected = [0; 64];
    while matches!((&*session.client).read(&mut unexpected), Ok(1..)) {}
    let mut state = session.state();
    state.closed = true;
    if !state.answered {
        let _ = killpg(group, Signal::SIGKILL);
    }
    drop(state);
    session.changed.notify_all();
}

/// Waits until the command ends, and leaves it to be reaped: its group keeps its number.
fn wait_unreaped(command: &Child) -> io::Result<()> {
    let id = i32::try_from(command.id())
        .ok()
        .and_then(process::Pid::from_raw);
    let id = id.ok_or_else(|| io::Error::other("no such process"))?;
    let ended = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
    loop {
        match process::waitid(WaitId::Pid(id), ended) {
            Err(Errno::INTR) => {}
            waited => return waited.map(drop).map_err(Into::into),
        }
    }
}

fn status(status: ExitStatus) -> u8 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(1)
}

fn start(request: Request) -> io::Result<Child> {
    let directory = OsString::from_vec(request.directory);
    let missing = |error: io::Error| {
        let directory = Path::new(&directory).display();
        io::Error::new(error.kind(), format!("bash in {directory}: {error}"))
    };
    Command::new("bash")
        .arg("-c")
        .arg(OsString::from_vec(request.command))
        .current_dir(&directory)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(missing)
}

fn refuse(client: &UnixStream, error: &io::Error) -> io::Result<()> {
    Frame::Refused(error.to_string().into_bytes()).write(&mut &*client)
}

/// Starts what follows the command: its two outputs, and its client.
fn follow(
    session: &Arc<Session>,
    sending: &Arc<Mutex<()>>,
    command: &mut Child,
    group: Pid,
) -> io::Result<()> {
    let thread = std::thread::Builder::new;
    if let Some(stdout) = command.stdout.take() {
        let (to, turn) = (Arc::clone(session), Arc::clone(sending));
        thread().spawn(move || copy(&to, &turn, stdout, Frame::Stdout))?;
    }
    if let Some(stderr) = command.stderr.take() {
        let (to, turn) = (Arc::clone(session), Arc::clone(sending));
        thread().spawn(move || copy(&to, &turn, stderr, Frame::Stderr))?;
    }
    let watched = Arc::clone(session);
    thread().spawn(move || kill_when_abandoned(&watched, group))?;
    Ok(())
}

fn answer(client: Arc<UnixStream>) -> io::Result<()> {
    client.set_read_timeout(Some(REQUEST_WAIT))?;
    let request = Request::read(&mut &*client)?;
    client.set_read_timeout(None)?;
    let mut command = match start(request) {
        Ok(command) => command,
        Err(error) => return refuse(&client, &error),
    };
    let group = Pid::from_raw(i32::try_from(command.id()).map_err(io::Error::other)?);
    let session = Arc::new(Session {
        client,
        state: Mutex::default(),
        changed: Condvar::new(),
    });
    let sending = Arc::new(Mutex::new(()));
    let followed =
        follow(&session, &sending, &mut command, group).and_then(|()| wait_unreaped(&command));
    if let Err(error) = followed {
        let _ = killpg(group, Signal::SIGKILL);
        let _ = command.wait();
        let _turn = sending.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = refuse(&session.client, &error);
        return session.client.shutdown(Shutdown::Both);
    }
    let mut state = session.state();
    state.exited = true;
    // With its client gone, what the command left in the background has no one to print to.
    while state.over < 2 && !state.closed {
        state = session
            .changed
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner);
    }
    // The thread that watches the client takes an answered command for one to leave alone.
    if state.closed {
        let _ = killpg(group, Signal::SIGKILL);
    }
    state.answered = true;
    drop(state);
    let ended = command.wait()?;
    let _turn = sending.lock().unwrap_or_else(PoisonError::into_inner);
    session.send(&Frame::Exited(status(ended)));
    session.state().closed = true;
    // Also ends the thread that watches the client.
    session.client.shutdown(Shutdown::Both)
}

/// Runs the commands that come through `socket`, each in a process group of its own, with this
/// process's environment.
///
/// # Errors
///
/// The socket cannot be created.
pub fn serve(socket: &Path) -> io::Result<()> {
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(socket)?;
    loop {
        match listener.accept() {
            Ok((client, _)) => {
                let client = Arc::new(client);
                let answered = Arc::clone(&client);
                // A client that fails is told nothing more, and the others go on. A container out
                // of processes has none for a thread either: that command alone is refused.
                let started = std::thread::Builder::new().spawn(move || answer(answered));
                if let Err(error) = started {
                    let _ = refuse(&client, &error);
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}
