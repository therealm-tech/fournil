//! fournil's configuration for a test, built from the operator configuration's own types: a
//! field renamed in `domain::config` breaks the build, not a run that costs money.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::budget::{Amount, Unit};
use domain::config::{
    AuthConfig, AutoRelease, Budgets, DatabaseConfig, Engines, LocalPi, LocalRunnerSettings,
    ModelProvidersConfig, OperatorConfig, PiConfig, ProjectConfig, RepositoryConfig, RoleConfig,
    Roles, RunnerConfig, Timing,
};
use domain::run::{Model, Usd};

use crate::sandbox::{ForgeSection, setting_or};

/// What a test sets in the configuration of a repository under test.
#[derive(Debug, Clone, Copy)]
pub struct Repository {
    pub auto_merge: bool,
    pub auto_release: bool,
}

impl Repository {
    /// The repository's section, fournil's defaults for everything the test does not set.
    pub fn on(self, forge: &ForgeSection) -> RepositoryConfig {
        let mut repository: RepositoryConfig =
            serde_json::from_value(serde_json::json!({ "forge": forge.id, "path": forge.path }))
                .unwrap();
        repository.auto_merge = self.auto_merge;
        repository.auto_release = AutoRelease {
            enabled: self.auto_release,
            grace: Duration::from_secs(1),
        };
        repository
    }
}

/// One project over `repositories`, the agents on `FOURNIL_E2E_MODEL`, each ticket and
/// release capped at `FOURNIL_E2E_TICKET_BUDGET`, and the database at `DATABASE_URL`.
pub fn operator(
    state_dir: PathBuf,
    forges: &[&ForgeSection],
    repositories: Vec<RepositoryConfig>,
) -> OperatorConfig {
    let role = RoleConfig {
        engine: domain::config::EngineKind::default(),
        model: Model(setting_or(
            "FOURNIL_E2E_MODEL",
            "anthropic/claude-haiku-5-5",
        )),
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
        projects: vec![ProjectConfig {
            name: "sandbox".to_owned(),
            repositories,
            context: Vec::new(),
            broker: false,
        }],
        roles: Roles {
            spec_check: role.clone(),
            author: role.clone(),
            reviewer: role,
            releaser: None,
        },
        engines: Engines {
            pi: PiConfig {
                pass_env: vec![
                    "ANTHROPIC_API_KEY".to_owned(),
                    "ANTHROPIC_OAUTH_TOKEN".to_owned(),
                ],
            },
        },
        runner: RunnerConfig {
            local: LocalRunnerSettings {
                pi: LocalPi {
                    program: std::env::var_os("FOURNIL_TEST_PI")
                        .map_or_else(|| LocalPi::default().program, Into::into),
                },
                ..LocalRunnerSettings::default()
            },
            ..RunnerConfig::default()
        },
        budgets: Budgets {
            unit: Unit::Usd,
            per_ticket: Amount::Usd(budget),
            per_release: Amount::Usd(budget),
            attempts: NonZeroU32::new(2).unwrap(),
            daily: Some(Amount::Usd(Usd(5.0))),
            per_milestone: None,
        },
        timing: Timing {
            poll_interval: Duration::from_secs(10),
            ci_timeout: Duration::from_mins(30),
            ..Timing::default()
        },
        webhooks: Vec::new(),
        auth: AuthConfig::default(),
        model_providers: ModelProvidersConfig::default(),
        state_dir,
        database: DatabaseConfig {
            url: std::env::var("DATABASE_URL").expect("DATABASE_URL names the e2e database"),
            password_file: None,
        },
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
        };
        let config = operator(
            dir.path().join("state"),
            &[&forge],
            vec![repository.on(&forge)],
        );

        write(&config, &path);

        let read: OperatorConfig =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read, config);
        assert_eq!(read.validate(), Ok(()));
    }
}
