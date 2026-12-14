//! fournil's configuration for a test, built from the operator configuration's own types: a
//! field renamed in `domain::config` breaks the build, not a run that costs money.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::config::{
    AutoRelease, Budgets, ClaudeCodeConfig, Engines, OperatorConfig, ProjectConfig,
    RepositoryConfig, RoleConfig, Roles, RunnerConfig, Timing, UiConfig,
};
use domain::run::{Model, Usd};

use crate::sandbox::{ForgeSection, setting_or};

/// What a test sets in the configuration of a repository under test.
#[derive(Debug, Clone, Copy)]
pub struct Repository {
    pub auto_merge: bool,
    pub auto_release: bool,
    pub concurrency: NonZeroU32,
}

impl Repository {
    /// The repository's section, fournil's defaults for everything the test does not set.
    pub fn on(self, forge: &ForgeSection) -> RepositoryConfig {
        let mut repository: RepositoryConfig =
            serde_json::from_value(serde_json::json!({ "forge": forge.id, "path": forge.path }))
                .unwrap();
        repository.auto_merge = self.auto_merge;
        repository.concurrency = self.concurrency;
        repository.auto_release = AutoRelease {
            enabled: self.auto_release,
            grace: Duration::from_secs(1),
        };
        repository
    }
}

/// One project over `repositories`, its agents sharing facts through the broker when `broker`
/// is set.
pub fn project(repositories: Vec<RepositoryConfig>, broker: bool) -> ProjectConfig {
    ProjectConfig {
        name: "sandbox".to_owned(),
        repositories,
        context: Vec::new(),
        broker,
    }
}

/// The agents on `FOURNIL_E2E_MODEL`, each ticket and release capped at
/// `FOURNIL_E2E_TICKET_BUDGET`, and the day at `daily`.
pub fn operator(
    state_dir: PathBuf,
    forges: &[&ForgeSection],
    project: ProjectConfig,
    daily: Usd,
) -> OperatorConfig {
    let role = RoleConfig {
        engine: domain::config::EngineKind::default(),
        model: Model(setting_or("FOURNIL_E2E_MODEL", "claude-haiku-5-5")),
    };
    let budget = setting_or("FOURNIL_E2E_TICKET_BUDGET", "1.0");
    let budget = Usd(budget
        .parse()
        .unwrap_or_else(|_| panic!("FOURNIL_E2E_TICKET_BUDGET is not a number: {budget}")));
    OperatorConfig {
        forges: forges
            .iter()
            .map(|f| (f.id.clone(), f.config.clone()))
            .collect(),
        projects: vec![project],
        roles: Roles {
            spec_check: role.clone(),
            author: role.clone(),
            reviewer: role,
            releaser: None,
        },
        engines: Engines {
            claude_code: ClaudeCodeConfig {
                pass_env: vec![
                    "ANTHROPIC_API_KEY".to_owned(),
                    "CLAUDE_CODE_OAUTH_TOKEN".to_owned(),
                ],
                ..ClaudeCodeConfig::default()
            },
        },
        runner: RunnerConfig::default(),
        budgets: Budgets {
            per_ticket: budget,
            per_release: budget,
            attempts: NonZeroU32::new(2).unwrap(),
            daily: Some(daily),
            per_milestone: None,
        },
        timing: Timing {
            poll_interval: Duration::from_secs(10),
            ci_timeout: Duration::from_mins(30),
            ..Timing::default()
        },
        webhooks: Vec::new(),
        ui: UiConfig::default(),
        state_dir,
    }
}

pub fn write(config: &OperatorConfig, path: &Path) {
    std::fs::write(path, toml::to_string(config).unwrap()).unwrap();
}

#[cfg(test)]
mod tests {
    use domain::config::ForgeConfig;
    use domain::repo::ForgeId;

    use super::*;

    fn gitlab() -> ForgeSection {
        ForgeSection {
            id: ForgeId("gitlab".to_owned()),
            config: ForgeConfig::Gitlab {
                url: "https://gitlab.example".to_owned(),
                token_file: PathBuf::from("/run/secrets/gitlab-token"),
            },
            path: "group/sandbox".to_owned(),
        }
    }

    #[test]
    fn writes_a_configuration_fournil_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fournil.toml");
        let forge = gitlab();
        let repository = Repository {
            auto_merge: true,
            auto_release: true,
            concurrency: NonZeroU32::new(2).unwrap(),
        };
        let config = operator(
            dir.path().join("state"),
            &[&forge],
            project(vec![repository.on(&forge)], true),
            Usd(7.0),
        );

        write(&config, &path);

        let read: OperatorConfig =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read, config);
        assert_eq!(read.validate(), Ok(()));
    }
}
