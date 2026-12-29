use std::ffi::OsString;
use std::io::{self, Read};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use crate::protocol::{Frame, MAX_CHUNK, Request};

/// How long the output of a command that exited may stay silent before it is taken for over:
/// what it left in the background can hold it open for good.
const QUIET: Duration = Duration::from_millis(100);
/// How long a client may take to send its command.
const REQUEST_WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    /// Nothing more goes to the client: it is gone, or was told the command's status.
    closed: bool,
    exited: bool,
    /// The command's outputs still open.
    open: usize,
    /// How many times something was read from them.
    reads: u64,
}

/// A command and its client.
struct Session {
    client: UnixStream,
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
        if frame.write(&mut &self.client).is_err() {
            self.state().closed = true;
        }
    }
}

/// Copies one output of the command to the client until it closes, and goes on reading once the
/// client is done with: what the command left in the background would die of a closed pipe.
fn copy(session: &Session, sending: &Mutex<()>, mut from: impl Read, frame: fn(Vec<u8>) -> Frame) {
    let mut chunk = vec![0; MAX_CHUNK];
    while let Ok(read @ 1..) = from.read(&mut chunk) {
        session.state().reads += 1;
        session.changed.notify_all();
        let _turn = sending.lock().unwrap_or_else(PoisonError::into_inner);
        session.send(&frame(chunk[..read].to_vec()));
    }
    session.state().open -= 1;
    session.changed.notify_all();
}

/// Kills the command's whole group once its client leaves before its end: how an engine stops a
/// command is to kill the process it takes for its shell.
fn kill_when_abandoned(session: &Session, group: Pid) {
    let mut unexpected = [0; 64];
    while matches!((&session.client).read(&mut unexpected), Ok(1..)) {}
    let mut state = session.state();
    state.closed = true;
    if !state.exited {
        let _ = killpg(group, Signal::SIGKILL);
    }
}

/// Waits until the outputs of a command that exited are closed, or silent for a while.
fn drain(session: &Session) {
    let mut state = session.state();
    while state.open > 0 {
        let reads = state.reads;
        let (woken, waited) = session
            .changed
            .wait_timeout(state, QUIET)
            .unwrap_or_else(PoisonError::into_inner);
        state = woken;
        if waited.timed_out() && state.reads == reads {
            return;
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

fn answer(client: UnixStream) -> io::Result<()> {
    client.set_read_timeout(Some(REQUEST_WAIT))?;
    let request = Request::read(&mut &client)?;
    client.set_read_timeout(None)?;
    let mut child = match start(request) {
        Ok(child) => child,
        Err(error) => return Frame::Refused(error.to_string().into_bytes()).write(&mut &client),
    };
    let group = Pid::from_raw(i32::try_from(child.id()).map_err(io::Error::other)?);
    let session = Arc::new(Session {
        client,
        state: Mutex::new(State {
            open: 2,
            ..State::default()
        }),
        changed: Condvar::new(),
    });
    let sending = Arc::new(Mutex::new(()));
    if let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) {
        let (to, turn) = (Arc::clone(&session), Arc::clone(&sending));
        std::thread::spawn(move || copy(&to, &turn, stdout, Frame::Stdout));
        let (to, turn) = (Arc::clone(&session), Arc::clone(&sending));
        std::thread::spawn(move || copy(&to, &turn, stderr, Frame::Stderr));
    }
    let watched = Arc::clone(&session);
    std::thread::spawn(move || kill_when_abandoned(&watched, group));
    let ended = child.wait()?;
    session.state().exited = true;
    drain(&session);
    let _turn = sending.lock().unwrap_or_else(PoisonError::into_inner);
    session.send(&Frame::Exited(status(ended)));
    session.state().closed = true;
    // Also ends the thread that watches the client.
    session.client.shutdown(std::net::Shutdown::Both)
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
            // A client that fails is told nothing more, and the others go on.
            Ok((client, _)) => drop(std::thread::spawn(move || answer(client))),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}
