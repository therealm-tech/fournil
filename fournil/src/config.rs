//! Reads the operator's configuration file at start-up, and its budgets again before each tick.

use std::path::{Path, PathBuf};

use domain::config::{Budgets, ConfigError, OperatorConfig, Roles};
use domain::run::Model;

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("cannot read the configuration file {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the configuration file {path} is not valid")]
    Parse {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },
    #[error("the configuration file {path} is not consistent")]
    Inconsistent {
        path: PathBuf,
        #[source]
        source: ConfigError,
    },
}

/// The operator's configuration, in TOML, checked for what its types alone cannot hold.
///
/// # Errors
///
/// A file that cannot be read, that is not the configuration's TOML, or that names a forge it
/// does not define or puts a repository in two projects.
pub fn load(path: &Path) -> Result<OperatorConfig, LoadError> {
    let text = std::fs::read_to_string(path).map_err(|source| LoadError::Read {
        path: path.to_owned(),
        source,
    })?;
    let config = parse(&text).map_err(|source| LoadError::Parse {
        path: path.to_owned(),
        source: Box::new(source),
    })?;
    config
        .validate()
        .map_err(|source| LoadError::Inconsistent {
            path: path.to_owned(),
            source,
        })?;
    tracing::debug!(
        path = %path.display(),
        forges = config.forges.len(),
        projects = config.projects.len(),
        state_dir = %config.state_dir.display(),
        "configuration loaded"
    );
    Ok(config)
}

fn parse(text: &str) -> Result<OperatorConfig, toml::de::Error> {
    toml::from_str(text)
}

/// The budgets of the file as it is now, for the `roles` fournil started with: every other
/// setting is read at start-up only.
///
/// # Errors
///
/// What [`load`] refuses, and a dollar budget over a role whose model has no price.
pub fn reload_budgets(
    path: &Path,
    roles: &Roles,
    priced: impl Fn(&Model) -> bool,
) -> Result<Budgets, LoadError> {
    let budgets = load(path)?.budgets;
    budgets
        .check_prices(roles, priced)
        .map_err(|source| LoadError::Inconsistent {
            path: path.to_owned(),
            source,
        })?;
    Ok(budgets)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use domain::budget::{Amount, Tokens};
    use domain::run::Usd;

    use super::*;

    const EXAMPLE: &str = r#"
state_dir = "/var/lib/fournil"

[database]
url = "postgres://fournil@db.example/fournil?sslmode=verify-full"
password_file = "/run/secrets/postgres-password"

[forges.github]
kind = "github"
app_id = 1234
private_key_file = "/run/secrets/github-app.pem"

[forges.corp]
kind = "gitlab"
url = "https://gitlab.corp.example"
token_file = "/run/secrets/gitlab-token"

[[projects]]
name = "shop"
context = [{ forge = "corp", path = "platform/libs/**" }]

[[projects.repositories]]
forge = "github"
path = "acme/shop"
auto_merge = true
auto_release = { enabled = true, grace = "30m" }

[roles]
spec_check = { model = "anthropic/claude-haiku-5-5" }
author = { model = "anthropic/claude-opus-5-5" }
reviewer = { model = "anthropic/claude-opus-5-5" }

[engines.pi]
pass_env = ["ANTHROPIC_OAUTH_TOKEN"]

[runner]
env = { UV_CACHE_DIR = "/var/cache/uv" }
identity = { name = "fournil-bot", email = "bot@example.com" }
stop_grace = "30s"

[runner.local]
home = "/etc/fournil/agent-home"

[runner.local.pi]
program = "/opt/pi/bin/pi"

[budgets]
per_ticket = 10.0
daily = 50.0

[timing]
poll_interval = "30s"

[[webhooks]]
kind = "slack"
url_file = "/run/secrets/slack-webhook"
"#;

    #[test]
    fn reads_a_configuration_written_in_toml() {
        let text = EXAMPLE;

        let config = parse(text).unwrap();

        let repo = &config.projects[0].repositories[0];
        assert!(repo.auto_merge);
        assert_eq!(repo.auto_release.grace, Duration::from_mins(30));
        assert_eq!(config.timing.poll_interval, Duration::from_secs(30));
        assert_eq!(config.engines.pi.pass_env, ["ANTHROPIC_OAUTH_TOKEN"]);
        assert_eq!(config.runner.env["UV_CACHE_DIR"], "/var/cache/uv");
        assert_eq!(config.runner.identity.name, "fournil-bot");
        assert_eq!(config.runner.stop_grace, Duration::from_secs(30));
        assert_eq!(
            config.runner.local.home,
            Some("/etc/fournil/agent-home".into())
        );
        assert_eq!(
            config.runner.local.pi.program,
            PathBuf::from("/opt/pi/bin/pi")
        );
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn refuses_a_file_naming_a_forge_it_does_not_define() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fournil.toml");
        std::fs::write(
            &path,
            EXAMPLE.replace("forge = \"github\"", "forge = \"gitea\""),
        )
        .unwrap();

        let loaded = load(&path);

        assert!(
            matches!(loaded, Err(LoadError::Inconsistent { .. })),
            "{loaded:?}"
        );
    }

    #[test]
    fn refuses_an_unknown_setting() {
        let text = format!("{EXAMPLE}\nauto_merge = true\n");

        let parsed = parse(&text);

        assert!(parsed.is_err());
    }

    #[test]
    fn refuses_a_file_whose_login_provider_lacks_its_issuer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fournil.toml");
        std::fs::write(
            &path,
            format!(
                "{EXAMPLE}\n[[auth.login_providers]]\nid = \"sso\"\nkind = \"oidc\"\n\
                 client_id = \"fournil\"\nclient_secret_file = \"/run/secrets/sso\"\n"
            ),
        )
        .unwrap();

        let loaded = load(&path);

        assert!(
            matches!(loaded, Err(LoadError::Inconsistent { .. })),
            "{loaded:?}"
        );
    }

    fn written(text: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fournil.toml");
        std::fs::write(&path, text).unwrap();
        (dir, path)
    }

    #[test]
    fn reads_the_budgets_again_as_the_file_now_sets_them() {
        let started = parse(EXAMPLE).unwrap();
        let (_dir, path) = written(&EXAMPLE.replace("per_ticket = 10.0", "per_ticket = 4.0"));

        let budgets = reload_budgets(&path, &started.roles, |_| true).unwrap();

        assert_eq!(budgets.per_ticket, Amount::Usd(Usd(4.0)));
    }

    #[test]
    fn refuses_budgets_in_dollars_over_a_model_with_no_price() {
        let started = parse(EXAMPLE).unwrap();
        let (_dir, path) = written(EXAMPLE);

        let budgets = reload_budgets(&path, &started.roles, |model| {
            model.0 != "anthropic/claude-opus-5-5"
        });

        assert!(
            matches!(
                budgets,
                Err(LoadError::Inconsistent {
                    source: ConfigError::UnpricedModel { .. },
                    ..
                })
            ),
            "{budgets:?}"
        );
    }

    #[test]
    fn lets_budgets_in_tokens_cover_a_model_with_no_price() {
        let started = parse(EXAMPLE).unwrap();
        let tokens = "[budgets]\nunit = \"tokens\"\nper_ticket = 2000000\nper_release = 500000\n";
        let (_dir, path) =
            written(&EXAMPLE.replace("[budgets]\nper_ticket = 10.0\ndaily = 50.0\n", tokens));

        let budgets = reload_budgets(&path, &started.roles, |_| false).unwrap();

        assert_eq!(budgets.per_ticket, Amount::Tokens(Tokens(2_000_000)));
    }

    #[test]
    fn names_the_file_it_cannot_read() {
        let path = Path::new("/nonexistent/fournil.toml");

        let loaded = load(path);

        assert!(
            matches!(&loaded, Err(LoadError::Read { path: p, .. }) if p == path),
            "{loaded:?}"
        );
    }
}
