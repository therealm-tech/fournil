//! A `fournil run` started for one scenario, on a state directory of its own.

use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use serde_json::Value;
use tokio::process::{Child, Command};

use crate::sandbox::{ForgeSection, setting_or};

/// What a scenario sets in the configuration of the repository under test.
pub struct Repository {
    pub auto_merge: bool,
    pub auto_release: bool,
}

pub struct Fournil {
    child: tokio::sync::Mutex<Child>,
    state_dir: PathBuf,
}

/// How long fournil has to stop its runs and exit once asked.
const STOP_DEADLINE: Duration = Duration::from_secs(60);

impl Fournil {
    /// Writes the configuration under `dir`, then starts `fournil run` on it. The engine
    /// gets the model provider's credential and nothing else from the test's environment.
    pub fn start(dir: &Path, forge: &ForgeSection, repository: &Repository) -> Self {
        let state_dir = dir.join("state");
        let config = dir.join("fournil.toml");
        let model = setting_or("FOURNIL_E2E_MODEL", "claude-haiku-5-5");
        std::fs::write(
            &config,
            format!(
                r#"state_dir = "{state_dir}"

[forges.{id}]
{table}
[[projects]]
name = "sandbox"

[[projects.repositories]]
forge = "{id}"
path = "{path}"
auto_merge = {auto_merge}
auto_release = {{ enabled = {auto_release}, grace = "1s" }}

[roles]
spec_check = {{ model = "{model}" }}
author = {{ model = "{model}" }}
reviewer = {{ model = "{model}" }}

[engines.claude_code]
pass_env = ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"]

[budgets]
per_ticket = {budget}
per_release = {budget}
attempts = 2
daily = 5.0

[timing]
poll_interval = "10s"
ci_timeout = "30m"
"#,
                state_dir = state_dir.display(),
                id = forge.id,
                table = forge.table,
                path = forge.path,
                auto_merge = repository.auto_merge,
                auto_release = repository.auto_release,
                budget = setting_or("FOURNIL_E2E_TICKET_BUDGET", "1.0"),
            ),
        )
        .unwrap();
        let log = std::fs::File::create(dir.join("fournil.log")).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_fournil"))
            .arg("run")
            .env("FOURNIL_CONFIG_FILE", &config)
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
            .unwrap();
        Self {
            child: tokio::sync::Mutex::new(child),
            state_dir,
        }
    }

    /// The events logged so far, in order.
    pub fn events(&self) -> Vec<Value> {
        std::fs::read_to_string(self.state_dir.join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    /// The events of `kind`, the last part of their type, about the issue `issue`.
    pub fn ticket_events(&self, kind: &str, issue: u64) -> Vec<Value> {
        self.events()
            .into_iter()
            .filter(|e| {
                e["type"] == format!("tech.therealm.fournil.{kind}") && e["data"]["issue"] == issue
            })
            .collect()
    }

    /// Whether the ticket moved from `from` to `to`.
    pub fn moved(&self, issue: u64, from: &str, to: &str) -> bool {
        self.ticket_events("ticket.moved", issue)
            .iter()
            .any(|e| e["data"]["from"] == from && e["data"]["to"] == to)
    }

    /// Fails the scenario when fournil exited on its own.
    /// Why the runs that crashed did, from their manifests: a crash leaves no event.
    pub fn crashes(&self) -> Vec<String> {
        let runs = self.state_dir.join("artifacts/runs");
        std::fs::read_dir(runs)
            .into_iter()
            .flatten()
            .filter_map(|run| std::fs::read_to_string(run.ok()?.path().join("manifest.json")).ok())
            .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(|manifest| manifest["end"]["end"] == "crashed")
            .map(|manifest| {
                manifest["end"]["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    }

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
