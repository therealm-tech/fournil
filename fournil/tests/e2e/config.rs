//! fournil's configuration for a test, built from the operator configuration's own types: a
//! field renamed in `domain::config` breaks the build, not a run that costs money.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::config::{
    AllowedHosts, AuthConfig, DatabaseConfig, Engines, LocalPi, LocalRunnerSettings,
    ModelProvidersConfig, OperatorConfig, PiConfig, Quotas, RunnerConfig, Timing,
};

/// The credentials sealed to the public key beside `private_key_file`, `gitlab` allowed when it
/// names a host, and the database at `DATABASE_URL`.
pub fn operator(
    state_dir: PathBuf,
    private_key_file: PathBuf,
    gitlab: Option<String>,
) -> OperatorConfig {
    OperatorConfig {
        quotas: Quotas::default(),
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
        sensitive_paths: domain::config::default_sensitive_paths(),
        auth: AuthConfig::default(),
        model_providers: ModelProvidersConfig {
            public_key_file: Some(private_key_file.with_extension("pub")),
            private_key_file: Some(private_key_file),
            ..ModelProvidersConfig::default()
        },
        allowed_hosts: AllowedHosts(gitlab.into_iter().collect()),
        webhook_hosts: AllowedHosts::default(),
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
    use super::*;

    #[test]
    fn writes_a_configuration_fournil_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fournil.toml");
        let config = operator(
            dir.path().join("state"),
            dir.path().join("credentials.pem"),
            Some("gitlab.example".to_owned()),
        );

        write(&config, &path);

        let read: OperatorConfig =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read, config);
        assert_eq!(read.validate(), Ok(()));
    }
}
