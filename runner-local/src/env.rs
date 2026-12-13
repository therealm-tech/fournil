//! The environment of everything the runner starts: emptied, then given back only what a
//! process needs to work at all.

use crate::GitIdentity;

/// What a child keeps of fournil's environment, whatever it is.
const INHERITED: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TMPDIR",
];

pub type Env = Vec<(String, String)>;

#[derive(Debug, Clone)]
pub struct BaseEnv {
    identity: GitIdentity,
}

impl BaseEnv {
    pub fn new(identity: GitIdentity) -> Self {
        Self { identity }
    }

    pub fn inherited() -> Env {
        INHERITED
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), std::env::var(name).ok()?)))
            .collect()
    }

    /// Keeps git away from the configuration of the account fournil runs as: its credential
    /// helpers would let an agent push, its signing settings would block on a passphrase.
    pub fn isolation(&self) -> Env {
        [
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_AUTHOR_NAME", &self.identity.name),
            ("GIT_AUTHOR_EMAIL", &self.identity.email),
            ("GIT_COMMITTER_NAME", &self.identity.name),
            ("GIT_COMMITTER_EMAIL", &self.identity.email),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
    }

    pub fn git(&self) -> Env {
        let mut env = Self::inherited();
        env.extend(self.isolation());
        env
    }
}

/// The variables named in `names` that fournil's own environment holds.
pub fn passed_through(names: &[String]) -> Env {
    names
        .iter()
        .filter_map(|name| Some((name.clone(), std::env::var(name).ok()?)))
        .collect()
}
