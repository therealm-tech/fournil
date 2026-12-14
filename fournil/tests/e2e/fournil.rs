//! A `fournil run` for one scenario, on a state directory of its own, with its UI on demand.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use domain::config::OperatorConfig;
use tokio::process::{Child, Command};

use crate::config;
use crate::log::Log;
use crate::sandbox::setting_or;

pub struct Fournil {
    child: tokio::sync::Mutex<Child>,
    /// `fournil ui` on the same configuration, when `FOURNIL_E2E_UI` is `1`.
    ui: Option<tokio::sync::Mutex<Child>>,
    state_dir: PathBuf,
}

/// The web UI's build, which `fournil ui` embeds when it exists at compile time and replaces
/// with a page saying it is not built otherwise.
const WEB_DIST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/web/dist");

/// How long fournil has to stop its runs and exit once asked.
const STOP_DEADLINE: Duration = Duration::from_secs(60);

/// Starts the fournil binary with `args` on the configuration in `config_file`, its log in
/// `log`. The engine gets the model provider's credential and nothing else from the test's
/// environment.
fn spawn(args: &[&str], config_file: &Path, log: &Path) -> Child {
    let log = std::fs::File::create(log).unwrap();
    Command::new(env!("CARGO_BIN_EXE_fournil"))
        .args(args)
        .env("FOURNIL_CONFIG_FILE", config_file)
        .env("FOURNIL_LOG_FORMAT", "json")
        .env(
            "FOURNIL_LOG_FILTER",
            "debug,h2=info,hyper=info,hyper_util=info,rustls=info,reqwest=info",
        )
        // fournil reads its forge credentials from files: the person's tokens stay out.
        .env_remove("FOURNIL_E2E_GITHUB_TOKEN")
        .env_remove("GITLAB_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

/// Sends `SIGTERM` and waits for the process to exit; `None` when it does not within
/// [`STOP_DEADLINE`], and is killed.
async fn terminate(child: &mut Child) -> Option<ExitStatus> {
    if let Some(status) = child.try_wait().unwrap() {
        return Some(status);
    }
    let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id()?).unwrap());
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).unwrap();
    if let Ok(status) = tokio::time::timeout(STOP_DEADLINE, child.wait()).await {
        return Some(status.unwrap());
    }
    child.kill().await.unwrap();
    None
}

/// Says something to whoever watches the test, even when the test harness captures its
/// output: `eprintln!` would only show once the test fails.
pub fn tell(message: &str) {
    let _ = writeln!(std::io::stderr(), "{message}");
}

impl Fournil {
    /// Writes `config` under `dir`, then starts `fournil run` on it, and `fournil ui` beside it
    /// when `FOURNIL_E2E_UI` is `1`, on a free loopback port with no login.
    pub fn start(dir: &Path, config: &OperatorConfig) -> Self {
        let config_file = dir.join("fournil.toml");
        config::write(config, &config_file);
        let child = spawn(&["run"], &config_file, &dir.join("fournil.log"));
        let ui = (setting_or("FOURNIL_E2E_UI", "") == "1").then(|| {
            assert!(
                Path::new(WEB_DIST).join("index.html").is_file(),
                "FOURNIL_E2E_UI is 1 but the web UI is not built in {WEB_DIST}: run the tests \
                 through `task test:e2e` or `task test:e2e:full`, which build it first"
            );
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|l| l.local_addr())
                .unwrap()
                .port();
            let listen = format!("127.0.0.1:{port}");
            let ui = spawn(
                &["ui", "--listen", &listen, "--auth", "none"],
                &config_file,
                &dir.join("fournil-ui.log"),
            );
            tell(&format!("fournil ui: http://{listen}"));
            tokio::sync::Mutex::new(ui)
        });
        Self {
            child: tokio::sync::Mutex::new(child),
            ui,
            state_dir: config.state_dir.clone(),
        }
    }

    /// What fournil has recorded so far.
    pub fn log(&self) -> Log {
        Log::read(&self.state_dir)
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Fails the scenario when fournil exited on its own.
    pub async fn assert_running(&self) {
        if let Some(status) = self.child.lock().await.try_wait().unwrap() {
            panic!("fournil exited on its own: {status}");
        }
    }

    /// Stops `fournil run` with `SIGTERM`, and the UI after it; `None` when fournil does not
    /// stop within its deadline, and is killed. A UI that stopped on its own is only reported.
    pub async fn stop(&self) -> Option<ExitStatus> {
        let stopped = terminate(&mut *self.child.lock().await).await;
        if let Some(ui) = &self.ui {
            let mut ui = ui.lock().await;
            if let Some(status) = ui.try_wait().unwrap() {
                tell(&format!("fournil ui had stopped on its own: {status}"));
            }
            terminate(&mut ui).await;
        }
        stopped
    }
}
