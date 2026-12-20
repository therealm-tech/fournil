//! Reads the operator's configuration file at start-up.

use std::path::{Path, PathBuf};

use domain::config::{ConfigError, OperatorConfig};

/// The sections that moved to each workspace's *Profiles* page.
const MOVED: [&str; 2] = ["roles", "budgets"];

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
    #[error(
        "the configuration file {path} sets `[{section}]`, which moved to each workspace: set \
         its models and budgets on the workspace's Profiles page, then remove the section"
    )]
    Moved {
        path: PathBuf,
        section: &'static str,
    },
}

/// The operator's configuration, in TOML, checked for what its types alone cannot hold.
///
/// # Errors
///
/// A file that cannot be read, that is not the configuration's TOML, that sets the models or
/// budgets workspaces now hold, or that names a forge it does not define or puts a repository
/// in two projects.
pub fn load(path: &Path) -> Result<OperatorConfig, LoadError> {
    let text = std::fs::read_to_string(path).map_err(|source| LoadError::Read {
        path: path.to_owned(),
        source,
    })?;
    if let Some(section) = moved(&text) {
        return Err(LoadError::Moved {
            path: path.to_owned(),
            section,
        });
    }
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

/// The first section of `text` that moved to the workspaces, when it is valid TOML: otherwise
/// parsing it says what is wrong.
fn moved(text: &str) -> Option<&'static str> {
    let table: toml::Table = toml::from_str(text).ok()?;
    MOVED
        .into_iter()
        .find(|section| table.contains_key(*section))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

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

[model_providers]
private_key_file = "/run/secrets/model-credentials.pem"
public_key_file = "/run/secrets/model-credentials.pub"

[engines.pi]
pass_env = ["HTTPS_PROXY"]

[runner]
env = { UV_CACHE_DIR = "/var/cache/uv" }
identity = { name = "fournil-bot", email = "bot@example.com" }
stop_grace = "30s"

[runner.local]
home = "/etc/fournil/agent-home"

[runner.local.pi]
program = "/opt/pi/bin/pi"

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
        assert_eq!(config.engines.pi.pass_env, ["HTTPS_PROXY"]);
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
    fn refuses_roles_and_budgets_and_says_where_they_moved() {
        let sections = [
            "[roles]\nauthor = { model = \"m\" }\n",
            "[budgets]\nper_ticket = 10.0\n",
        ];

        for section in sections {
            let (_dir, path) = written(&format!("{EXAMPLE}\n{section}"));

            let loaded = load(&path);

            let message = loaded.map(drop).unwrap_err().to_string();
            assert!(message.contains("Profiles page"), "{section}: {message}");
        }
    }

    #[test]
    fn loads_the_docker_compose_example() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../deploy/docker-compose/fournil.example.toml");

        let loaded = load(&path);

        let config = loaded.unwrap();
        assert!(config.runner.docker.is_some());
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
