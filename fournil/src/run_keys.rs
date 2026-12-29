//! The public keys a run's credentials are sealed to: the runners' for what the run starts from,
//! the gateway's for its model's. Each opens what it seals and nothing else, so no two are one.

use std::path::{Path, PathBuf};

use domain::config::OperatorConfig;
use store_postgres::credentials::{KeyError, OpeningKey, SealingKey};

#[derive(Debug, thiserror::Error)]
pub enum RunKeyError {
    #[error(transparent)]
    Key(#[from] KeyError),
    #[error(
        "`{0}` holds the key of `[model_providers]`: whoever has its private key would open every stored credential, give it a key pair of its own"
    )]
    Stored(PathBuf),
    #[error(
        "`{0}` holds the model gateway's key: the runners would open the credentials of the runs' models, give them a key pair of their own"
    )]
    Gateway(PathBuf),
    #[error("set `runner.private_key_file`, the key that opens the runs asked of the runners")]
    NoPrivateKey,
    #[error(
        "`runner.public_key_file` asks for runners apart, which need `[runner.kubernetes]` or `[runner.docker]`"
    )]
    NoHost,
    #[error(
        "`runner.public_key_file` asks for runners apart, which reach a `fournil gateway` apart: set `runner.docker.gateway.public_key_file` in place of `listen`"
    )]
    NoGateway,
    #[error(
        "`runner.public_key_file` asks for runners apart, whose runs reach a `fournil broker`: remove `listen` from the `broker` of `[runner.kubernetes]` or `[runner.docker]`"
    )]
    NoBroker,
}

/// What a scheduler asks for the runs of the runners apart with.
#[derive(Debug, Clone)]
pub struct RunnersApart {
    pub runners: SealingKey,
    pub gateway: SealingKey,
    pub gateway_url: String,
    pub broker_url: String,
}

impl RunnersApart {
    /// `None` when the configuration names no runner apart.
    ///
    /// # Errors
    ///
    /// A key that cannot be read or serves another purpose, or runs that would reach no gateway.
    pub fn read(config: &OperatorConfig) -> Result<Option<Self>, RunKeyError> {
        let Some(path) = &config.runner.public_key_file else {
            return Ok(None);
        };
        let runners = SealingKey::read(path)?;
        refuse_stored(config, path, &runners)?;
        let (gateway_url, key) = gateway(config)?;
        let gateway = gateway_key(config, key)?;
        if gateway == runners {
            return Err(RunKeyError::Gateway(path.clone()));
        }
        let broker = config.runner.broker().ok_or(RunKeyError::NoHost)?;
        if broker.listen.is_some() {
            return Err(RunKeyError::NoBroker);
        }
        Ok(Some(Self {
            runners,
            gateway,
            gateway_url: gateway_url.to_owned(),
            broker_url: broker::url(&broker.url),
        }))
    }
}

/// The URL of the gateway apart, and the file of its public key.
fn gateway(config: &OperatorConfig) -> Result<(&str, &Path), RunKeyError> {
    if let Some(kubernetes) = &config.runner.kubernetes {
        let gateway = &kubernetes.gateway;
        return Ok((&gateway.url, &gateway.public_key_file));
    }
    let Some(docker) = &config.runner.docker else {
        return Err(RunKeyError::NoHost);
    };
    let key = docker.gateway.public_key_file.as_deref();
    Ok((&docker.gateway.url, key.ok_or(RunKeyError::NoGateway)?))
}

/// The public key of `fournil gateway`, at `path`.
///
/// # Errors
///
/// A key that cannot be read, or that of the stored credentials.
pub fn gateway_key(config: &OperatorConfig, path: &Path) -> Result<SealingKey, RunKeyError> {
    let key = SealingKey::read(path)?;
    refuse_stored(config, path, &key)?;
    Ok(key)
}

/// The private key of the runners, which opens the runs asked of them. The scheduler, which has the
/// other keys, is the one that refuses a key they share; a runner has the gateway's public one.
///
/// # Errors
///
/// No key, one that cannot be read, or the gateway's.
pub fn runners_key(config: &OperatorConfig) -> Result<OpeningKey, RunKeyError> {
    let path = config.runner.private_key_file.as_deref();
    let path = path.ok_or(RunKeyError::NoPrivateKey)?;
    let key = OpeningKey::read(path)?;
    if let Ok((_, gateway)) = gateway(config)
        && SealingKey::read(gateway)? == *key.sealing_key()
    {
        return Err(RunKeyError::Gateway(path.to_owned()));
    }
    Ok(key)
}

/// Refuses `key`, read at `path`, when it opens the stored credentials: a scheduler is given the
/// private keys of `[model_providers]` alone, a web UI their public one.
fn refuse_stored(
    config: &OperatorConfig,
    path: &Path,
    key: &SealingKey,
) -> Result<(), RunKeyError> {
    let stored = &config.model_providers;
    let mut same = match &stored.public_key_file {
        Some(public) => SealingKey::read(public)? == *key,
        None => false,
    };
    let private = stored.private_key_file.iter();
    for private in private.chain(&stored.previous_private_key_files) {
        same |= OpeningKey::read(private)?.sealing_key() == key;
    }
    if same {
        return Err(RunKeyError::Stored(path.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Keys {
        dir: tempfile::TempDir,
    }

    impl Keys {
        /// A key pair for each of `names`, in a directory of theirs.
        fn of(names: &[&str]) -> Self {
            let keys = Self {
                dir: tempfile::tempdir().unwrap(),
            };
            for name in names {
                OpeningKey::generate()
                    .write(&keys.private(name), &keys.public(name))
                    .unwrap();
            }
            keys
        }

        fn private(&self, name: &str) -> PathBuf {
            self.dir.path().join(format!("{name}.pem"))
        }

        fn public(&self, name: &str) -> PathBuf {
            self.dir.path().join(format!("{name}.pub"))
        }

        /// Runs in pods, asked of the runners with the key of `runners`.
        fn config(&self, runners: &str) -> OperatorConfig {
            serde_json::from_value(serde_json::json!({
                "state_dir": self.dir.path(),
                "database": {"url": "postgres://fournil@localhost/fournil"},
                "model_providers": {"public_key_file": self.public("stored")},
                "runner": {
                    "public_key_file": self.public(runners),
                    "private_key_file": self.private(runners),
                    "kubernetes": {
                        "image": "fournil-run", "tools_image": "fournil-tools:1",
                        "broker": {"url": "http://broker:7070/"},
                        "gateway": {
                            "url": "http://gateway",
                            "public_key_file": self.public("gateway"),
                        },
                    },
                },
            }))
            .unwrap()
        }
    }

    fn keys() -> Keys {
        Keys::of(&["stored", "gateway", "runners"])
    }

    #[test]
    fn reads_the_keys_of_the_runners_and_of_their_gateway() {
        let config = keys_config("runners");

        let apart = RunnersApart::read(&config.1).unwrap().unwrap();

        assert_ne!(apart.runners, apart.gateway);
        assert_eq!(apart.gateway_url, "http://gateway");
        assert_eq!(apart.broker_url, "http://broker:7070/mcp");
    }

    #[test]
    fn refuses_runners_apart_whose_runs_would_reach_no_broker() {
        let (_keys, mut config) = keys_config("runners");
        let kubernetes = config.runner.kubernetes.as_mut().unwrap();
        kubernetes.broker.listen = Some("0.0.0.0:7070".parse().unwrap());

        let read = RunnersApart::read(&config);

        assert!(matches!(read, Err(RunKeyError::NoBroker)), "{read:?}");
    }

    /// The keys, kept for as long as the configuration that names them.
    fn keys_config(runners: &str) -> (Keys, OperatorConfig) {
        let keys = keys();
        let config = keys.config(runners);
        (keys, config)
    }

    #[test]
    fn refuses_the_stored_credentials_key_as_the_runners() {
        let (_keys, config) = keys_config("stored");

        let read = RunnersApart::read(&config);

        assert!(matches!(read, Err(RunKeyError::Stored(_))), "{read:?}");
    }

    #[test]
    fn refuses_the_stored_credentials_key_when_only_its_private_part_is_configured() {
        for previous in [false, true] {
            let (keys, mut config) = keys_config("stored");
            let stored = &mut config.model_providers;
            stored.public_key_file = None;
            if previous {
                stored.previous_private_key_files = vec![keys.private("stored")];
            } else {
                stored.private_key_file = Some(keys.private("stored"));
            }

            let read = RunnersApart::read(&config);

            let refused = matches!(read, Err(RunKeyError::Stored(_)));
            assert!(refused, "previous: {previous}, {read:?}");
        }
    }

    #[test]
    fn refuses_to_run_with_the_gateway_s_private_key() {
        let (_keys, config) = keys_config("gateway");

        let read = runners_key(&config);

        assert!(matches!(read, Err(RunKeyError::Gateway(_))));
    }

    #[test]
    fn refuses_the_gateway_s_key_as_the_runners() {
        let (_keys, config) = keys_config("gateway");

        let read = RunnersApart::read(&config);

        assert!(matches!(read, Err(RunKeyError::Gateway(_))), "{read:?}");
    }

    #[test]
    fn refuses_the_stored_credentials_key_as_the_gateway_s() {
        let (keys, config) = keys_config("runners");

        let read = gateway_key(&config, &keys.public("stored"));

        assert!(matches!(read, Err(RunKeyError::Stored(_))), "{read:?}");
    }

    #[test]
    fn refuses_runners_apart_that_would_run_the_agents_on_their_own_host() {
        let (_keys, mut config) = keys_config("runners");
        config.runner.kubernetes = None;

        let read = RunnersApart::read(&config);

        assert!(matches!(read, Err(RunKeyError::NoHost)), "{read:?}");
    }
}
