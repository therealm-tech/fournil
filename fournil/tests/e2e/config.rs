//! fournil's configuration for a test, built from the operator configuration's own types: a
//! field renamed in `domain::config` breaks the build, not a run that costs money.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::config::{
    AllowedHosts, AuthConfig, AutoRelease, DatabaseConfig, Engines, LocalPi, LocalRunnerSettings,
    ModelProvidersConfig, OperatorConfig, PiConfig, ProjectConfig, RepositoryConfig, RunnerConfig,
    Timing,
};

use crate::sandbox::ForgeSection;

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

/// One project over `repositories`, the model credentials sealed to the public key beside
/// `private_key_file`, and the database at `DATABASE_URL`.
pub fn operator(
    state_dir: PathBuf,
    private_key_file: PathBuf,
    forges: &[&ForgeSection],
    repositories: Vec<RepositoryConfig>,
) -> OperatorConfig {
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
        engines: Engines {
            pi: PiConfig::default(),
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
        timing: Timing {
            poll_interval: Duration::from_secs(10),
            ci_timeout: Duration::from_mins(30),
            ..Timing::default()
        },
        webhooks: Vec::new(),
        auth: AuthConfig::default(),
        model_providers: ModelProvidersConfig {
            public_key_file: Some(private_key_file.with_extension("pub")),
            private_key_file: Some(private_key_file),
            ..ModelProvidersConfig::default()
        },
        allowed_hosts: AllowedHosts::default(),
        state_dir,
        database: DatabaseConfig {
            url: std::env::var("DATABASE_URL").expect("DATABASE_URL names the e2e database"),
            password_file: None,
            roles: BTreeMap::new(),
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
            dir.path().join("credentials.pem"),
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
