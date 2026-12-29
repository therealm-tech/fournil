use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;
use tempfile::TempDir;

const PROGRAM: &str = env!("CARGO_BIN_EXE_fournil-tools");

fn pid(id: u32) -> Pid {
    Pid::from_raw(i32::try_from(id).unwrap())
}

/// A server, or what keeps one up, killed with everything it started that kept its group.
struct Tools {
    dir: TempDir,
    process: Child,
}

impl Drop for Tools {
    fn drop(&mut self) {
        let _ = killpg(pid(self.process.id()), Signal::SIGKILL);
        let _ = self.process.wait();
    }
}

impl Tools {
    fn start(args: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let process = Command::new(PROGRAM)
            .args(args)
            .env("FOURNIL_TOOLS_SOCKET", dir.path().join("socket"))
            .env("OF_THE_TOOLS", "yes")
            .process_group(0)
            .spawn()
            .unwrap();
        Self { dir, process }
    }

    fn serve() -> Self {
        Self::start(&["serve"])
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The command as an engine starts its shell, with a secret of its own in the environment.
    fn command(&self, command: &str) -> Command {
        let mut shell = Command::new(PROGRAM);
        shell
            .args(["-c", command])
            .current_dir(self.dir.path())
            .env("FOURNIL_TOOLS_SOCKET", self.path("socket"))
            .env("OF_THE_ENGINE", "secret")
            .process_group(0);
        shell
    }

    fn run(&self, command: &str) -> Output {
        self.command(command).output().unwrap()
    }
}

fn wait_for(what: impl Fn() -> bool) -> bool {
    let since = Instant::now();
    while since.elapsed() < Duration::from_secs(20) {
        if what() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// The process id a command wrote to `path`.
fn written_pid(path: &Path) -> Pid {
    let read = || {
        std::fs::read_to_string(path)
            .ok()?
            .trim()
            .parse()
            .ok()
            .map(Pid::from_raw)
    };
    assert!(
        wait_for(|| read().is_some()),
        "no pid in {}",
        path.display()
    );
    read().unwrap()
}

fn is_gone(process: Pid) -> bool {
    kill(process, None).is_err()
}

#[test]
fn hands_back_the_output_and_the_status_of_a_command() {
    let tools = Tools::serve();

    let output = tools.run("echo out; echo err >&2; exit 7");

    assert_eq!(output.stdout, b"out\n");
    assert_eq!(output.stderr, b"err\n");
    assert_eq!(output.status.code(), Some(7));
}

#[test]
fn runs_a_command_in_the_directory_of_its_client() {
    let tools = Tools::serve();
    std::fs::write(tools.path("here"), "").unwrap();

    let output = tools.run("ls here");

    assert_eq!(output.stdout, b"here\n");
}

#[test]
fn gives_a_command_the_server_s_environment_and_none_of_its_client_s() {
    let tools = Tools::serve();

    let output = tools.run("echo \"$OF_THE_TOOLS:$OF_THE_ENGINE\"");

    assert_eq!(output.stdout, b"yes:\n");
}

#[test]
fn hands_back_an_output_larger_than_a_frame_whole() {
    let tools = Tools::serve();

    let output = tools.run("head -c 5000000 /dev/zero");

    assert_eq!(output.stdout.len(), 5_000_000);
}

#[test]
fn gives_the_status_a_shell_gives_a_command_killed_by_a_signal() {
    let tools = Tools::serve();

    let output = tools.run("kill -KILL $$");

    assert_eq!(output.status.code(), Some(137));
}

#[test]
fn runs_commands_side_by_side() {
    let tools = Tools::serve();
    let mut waiting = tools
        .command("until [ -e go ]; do sleep 0.05; done")
        .spawn()
        .unwrap();

    let output = tools.run("touch go; echo done");

    assert_eq!(output.stdout, b"done\n");
    assert!(waiting.wait().unwrap().success());
}

#[test]
fn kills_a_command_and_what_it_started_once_its_client_is_killed() {
    let tools = Tools::serve();
    let mut client = tools
        .command("sleep 300 & echo $! > child; wait")
        .spawn()
        .unwrap();
    let child = written_pid(&tools.path("child"));

    killpg(pid(client.id()), Signal::SIGKILL).unwrap();
    client.wait().unwrap();

    assert!(wait_for(|| is_gone(child)));
}

#[test]
fn leaves_what_a_command_put_in_the_background_running_once_it_ended() {
    let tools = Tools::serve();
    let command = "(for i in $(seq 40); do echo tick; sleep 0.05; done; touch over) & sleep 0.2";

    let output = tools.run(&format!("{command}; exec 1>&- 2>&-"));

    assert!(output.status.success());
    assert!(wait_for(|| tools.path("over").exists()));
}

#[test]
fn does_not_wait_for_a_silent_process_that_holds_the_output_open() {
    let tools = Tools::serve();
    let since = Instant::now();

    let output = tools.run("sleep 60 & echo $! > child; echo started");

    assert_eq!(output.stdout, b"started\n");
    assert!(since.elapsed() < Duration::from_secs(30));
    kill(written_pid(&tools.path("child")), Signal::SIGKILL).unwrap();
}

#[test]
fn says_so_when_the_server_dies_under_a_command() {
    let tools = Tools::serve();
    let mut client = tools
        .command("echo $$ > shell; exec sleep 300")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let shell = written_pid(&tools.path("shell"));

    kill(pid(tools.process.id()), Signal::SIGKILL).unwrap();

    let mut stderr = String::new();
    client
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert_eq!(client.wait().unwrap().code(), Some(125));
    assert!(stderr.contains("its server stopped"), "{stderr}");
    let _ = kill(shell, Signal::SIGKILL);
}

#[test]
fn starts_the_server_again_once_a_command_killed_it() {
    let tools = Tools::start(&["init", "--deadline", "60"]);
    let server = tools.run("echo $PPID");
    let server: i32 = String::from_utf8_lossy(&server.stdout)
        .trim()
        .parse()
        .unwrap();
    kill(Pid::from_raw(server), Signal::SIGKILL).unwrap();
    assert!(wait_for(|| is_gone(Pid::from_raw(server))));

    let output = tools.run("echo back");

    assert_eq!(output.stdout, b"back\n");
}

#[test]
fn ends_at_its_deadline() {
    let mut tools = Tools::start(&["init", "--deadline", "1"]);

    let ended = tools.process.wait().unwrap();

    assert!(ended.success());
}

#[test]
fn loses_nothing_of_what_a_client_is_slow_to_read() {
    let tools = Tools::serve();
    let client = tools
        .command("head -c 3000000 /dev/zero; echo FAILED >&2; exit 3")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    std::thread::sleep(Duration::from_millis(600));
    let output = client.wait_with_output().unwrap();

    assert_eq!(output.stdout.len(), 3_000_000);
    assert_eq!(output.stderr, b"FAILED\n");
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn kills_what_a_command_left_talking_once_its_client_is_killed() {
    let tools = Tools::serve();
    let mut client = tools
        .command("(while :; do echo t; sleep 0.02; done) & echo $! > left")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let left = written_pid(&tools.path("left"));
    std::thread::sleep(Duration::from_millis(300));

    killpg(pid(client.id()), Signal::SIGKILL).unwrap();
    client.wait().unwrap();

    assert!(wait_for(|| is_gone(left)));
}
