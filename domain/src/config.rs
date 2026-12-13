use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::outcome::Role;
use crate::run::{Model, Usd};
use crate::ticket::RepoPath;

/// What fournil may do, set by the operator and out of reach of any repository. Credentials
/// are files, never values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorConfig {
    pub forge: ForgeConfig,
    pub repositories: Vec<RepositoryConfig>,
    pub roles: Roles,
    #[serde(default)]
    pub engines: Engines,
    pub budgets: Budgets,
    #[serde(default)]
    pub timing: Timing,
    #[serde(default)]
    pub webhooks: Vec<Webhook>,
    /// Holds the artifact store, the event log and the workspaces.
    pub state_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ForgeConfig {
    Github {
        #[serde(default = "github_api_url")]
        api_url: String,
        app_id: u64,
        private_key_file: PathBuf,
    },
    Gitlab {
        url: String,
        token_file: PathBuf,
    },
}

fn github_api_url() -> String {
    "https://api.github.com".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryConfig {
    pub path: RepoPath,
    /// How many tickets of the repository run at once.
    #[serde(default = "one")]
    pub concurrency: NonZeroU32,
    #[serde(default)]
    pub auto_merge: bool,
    #[serde(default)]
    pub auto_release: AutoRelease,
    /// When set, only the issues of these accounts become tickets.
    #[serde(default)]
    pub allowed_authors: Option<Vec<String>>,
    /// Globs on top of [`DEFAULT_SENSITIVE_PATHS`].
    #[serde(default)]
    pub sensitive_paths: Vec<String>,
    /// Above this many changed lines, auto-merge is off for the pull request.
    #[serde(default = "max_diff_lines")]
    pub max_diff_lines: u32,
}

/// The paths through which an agent could widen its own power or get around the gates.
/// Touching one turns auto-merge off for the pull request.
pub const DEFAULT_SENSITIVE_PATHS: &[&str] = &[
    ".github/workflows/**",
    ".github/actions/**",
    ".gitlab-ci.yml",
    ".gitlab/ci/**",
    "**/CODEOWNERS",
    "**/Cargo.toml",
    "**/Cargo.lock",
    "**/package.json",
    "**/package-lock.json",
    "**/pnpm-lock.yaml",
    "**/yarn.lock",
    "**/pyproject.toml",
    "**/uv.lock",
    "**/requirements*.txt",
    "**/go.mod",
    "**/go.sum",
    "**/.claude/**",
    "**/CLAUDE.md",
    "**/AGENTS.md",
    "mise.toml",
    "mise.lock",
    "pollen.yaml",
];

impl RepositoryConfig {
    pub fn sensitive_paths(&self) -> impl Iterator<Item = &str> {
        DEFAULT_SENSITIVE_PATHS
            .iter()
            .copied()
            .chain(self.sensitive_paths.iter().map(String::as_str))
    }
}

fn one() -> NonZeroU32 {
    NonZeroU32::MIN
}

fn max_diff_lines() -> u32 {
    1000
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoRelease {
    #[serde(default)]
    pub enabled: bool,
    /// How long a milestone stays complete before fournil closes it.
    #[serde(default = "release_grace", with = "humantime_serde")]
    pub grace: Duration,
}

fn release_grace() -> Duration {
    Duration::from_hours(1)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Roles {
    pub spec_check: RoleConfig,
    pub author: RoleConfig,
    pub reviewer: RoleConfig,
}

impl Roles {
    #[must_use]
    pub fn get(&self, role: Role) -> &RoleConfig {
        match role {
            Role::SpecCheck => &self.spec_check,
            Role::Author => &self.author,
            Role::Reviewer => &self.reviewer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleConfig {
    #[serde(default)]
    pub engine: EngineKind,
    pub model: Model,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EngineKind {
    #[default]
    ClaudeCode,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Engines {
    #[serde(default)]
    pub claude_code: ClaudeCodeConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaudeCodeConfig {
    #[serde(default = "claude_program")]
    pub program: PathBuf,
    /// The variables of fournil's environment the engine receives, its model provider's
    /// credentials among them. It gets no other.
    #[serde(default)]
    pub pass_env: Vec<String>,
}

impl Default for ClaudeCodeConfig {
    fn default() -> Self {
        Self {
            program: claude_program(),
            pass_env: Vec::new(),
        }
    }
}

fn claude_program() -> PathBuf {
    PathBuf::from("claude")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budgets {
    /// Covers every attempt at a ticket.
    pub per_ticket: Usd,
    #[serde(default = "attempts")]
    pub attempts: NonZeroU32,
    #[serde(default)]
    pub daily: Option<Usd>,
    #[serde(default)]
    pub per_milestone: Option<Usd>,
}

fn attempts() -> NonZeroU32 {
    NonZeroU32::new(3).unwrap_or(NonZeroU32::MIN)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    #[serde(default = "poll_interval", with = "humantime_serde")]
    pub poll_interval: Duration,
    /// How long CI may stay pending before the ticket needs a human.
    #[serde(default = "ci_timeout", with = "humantime_serde")]
    pub ci_timeout: Duration,
    /// How often an unanswered question is recalled.
    #[serde(default = "reminder_interval", with = "humantime_serde")]
    pub reminder_interval: Duration,
    /// Closes an issue whose question stays unanswered this long; never when unset.
    #[serde(default, with = "humantime_serde")]
    pub close_unanswered_after: Option<Duration>,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll_interval: poll_interval(),
            ci_timeout: ci_timeout(),
            reminder_interval: reminder_interval(),
            close_unanswered_after: None,
        }
    }
}

fn poll_interval() -> Duration {
    Duration::from_mins(1)
}

fn ci_timeout() -> Duration {
    Duration::from_hours(1)
}

fn reminder_interval() -> Duration {
    Duration::from_hours(24)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    Slack,
    Discord,
    Teams,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Webhook {
    pub kind: ChatKind,
    /// A webhook URL grants posting: it is read from a file like any credential.
    pub url_file: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal() -> serde_json::Value {
        serde_json::json!({
            "forge": {"kind": "github", "app_id": 1234, "private_key_file": "/run/secrets/app.pem"},
            "repositories": [{"path": "acme/shop"}],
            "roles": {
                "spec_check": {"model": "claude-haiku-5-5"},
                "author": {"model": "claude-opus-5-5"},
                "reviewer": {"model": "claude-opus-5-5"},
            },
            "budgets": {"per_ticket": 10.0},
            "state_dir": "/var/lib/fournil",
        })
    }

    #[test]
    fn fills_every_optional_setting_with_its_safe_default() {
        let json = minimal();

        let config: OperatorConfig = serde_json::from_value(json).unwrap();

        let repo = &config.repositories[0];
        assert_eq!(repo.concurrency, NonZeroU32::MIN);
        assert!(!repo.auto_merge);
        assert!(!repo.auto_release.enabled);
        assert_eq!(repo.allowed_authors, None);
        assert_eq!(config.budgets.attempts.get(), 3);
        assert_eq!(config.timing, Timing::default());
        assert_eq!(config.engines.claude_code.pass_env, Vec::<String>::new());
        assert_eq!(config.roles.author.engine, EngineKind::ClaudeCode);
        assert_eq!(
            config.forge,
            ForgeConfig::Github {
                api_url: "https://api.github.com".into(),
                app_id: 1234,
                private_key_file: "/run/secrets/app.pem".into(),
            }
        );
    }

    #[test]
    fn reads_durations_written_for_humans() {
        let mut json = minimal();
        json["timing"] =
            serde_json::json!({"ci_timeout": "90m", "close_unanswered_after": "14days"});

        let config: OperatorConfig = serde_json::from_value(json).unwrap();

        assert_eq!(config.timing.ci_timeout, Duration::from_mins(90));
        assert_eq!(
            config.timing.close_unanswered_after,
            Some(Duration::from_hours(14 * 24))
        );
    }

    #[test]
    fn rejects_an_unknown_setting() {
        let mut json = minimal();
        json["auto_merge"] = serde_json::json!(true);

        let config = serde_json::from_value::<OperatorConfig>(json);

        assert!(config.is_err());
    }

    #[test]
    fn adds_the_repositorys_sensitive_paths_to_the_defaults() {
        let mut json = minimal();
        json["repositories"][0]["sensitive_paths"] = serde_json::json!(["infra/**"]);
        let config: OperatorConfig = serde_json::from_value(json).unwrap();

        let paths: Vec<_> = config.repositories[0].sensitive_paths().collect();

        assert_eq!(paths.len(), DEFAULT_SENSITIVE_PATHS.len() + 1);
        assert!(paths.contains(&"infra/**"));
        assert!(paths.contains(&"**/CLAUDE.md"));
    }

    #[test]
    fn picks_the_settings_of_a_role() {
        let config: OperatorConfig = serde_json::from_value(minimal()).unwrap();

        let model = &config.roles.get(Role::SpecCheck).model;

        assert_eq!(model, &Model("claude-haiku-5-5".into()));
    }
}
