//! A `fournil standalone` started for one scenario, on a state directory of its own.

use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use domain::config::{Component, OperatorConfig};
use store_postgres::Database;
use store_postgres::artifacts::PgArtifactStore;
use store_postgres::event_log::PgEventLog;
use tokio::process::{Child, Command};

use crate::config;
use crate::log::Log;

pub struct Fournil {
    child: tokio::sync::Mutex<Child>,
    events: PgEventLog,
    artifacts: PgArtifactStore,
}

/// How long fournil has to stop its runs and exit once asked.
const STOP_DEADLINE: Duration = Duration::from_secs(60);

impl Fournil {
    /// Writes `config` under `dir`, then starts `fournil standalone` on it. The engine gets the model
    /// provider's credential from the workspace, never from the test's environment.
    pub async fn start(dir: &Path, config: &OperatorConfig) -> Self {
        let database = Database::connect(&config.database, Component::Ui)
            .await
            .unwrap();
        let config_file = dir.join("fournil.toml");
        config::write(config, &config_file);
        let log = std::fs::File::create(dir.join("fournil.log")).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_fournil"))
            .arg("standalone")
            .args(["--listen", "127.0.0.1:0"])
            .env("FOURNIL_CONFIG_FILE", &config_file)
            .env("FOURNIL_LOG_FORMAT", "json")
            .env(
                "FOURNIL_LOG_FILTER",
                "debug,h2=info,hyper=info,hyper_util=info,rustls=info,reqwest=info",
            )
            // fournil reads its forge credentials from files: the person's tokens stay out.
            .env_remove("FOURNIL_E2E_GITHUB_TOKEN")
            .env_remove("GITLAB_TOKEN")
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_OAUTH_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self {
            child: tokio::sync::Mutex::new(child),
            events: database.event_log(),
            artifacts: database.artifacts(),
        }
    }

    /// What fournil has recorded so far.
    pub async fn log(&self) -> Log {
        Log::read(&self.events, &self.artifacts).await
    }

    /// Fails the scenario when fournil exited on its own.
    pub async fn assert_running(&self) {
        if let Some(status) = self.child.lock().await.try_wait().unwrap() {
            panic!("fournil exited on its own: {status}");
        }
    }

    /// Sends `SIGTERM` and waits for fournil to stop its runs and exit; `None` when it does
    /// not within its deadline, and is killed.
    pub async fn stop(&self) -> Option<ExitStatus> {
        let mut child = self.child.lock().await;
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
}
