//! Forge adapter for GitHub, authenticated as a GitHub App or with a fine-grained personal
//! access token.

mod api;
mod auth;
mod change_requests;
mod check;
mod ci;
mod labels;
mod model;
mod repositories;
mod tickets;

#[cfg(test)]
mod sandbox;
#[cfg(test)]
mod testing;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use domain::ports::PortResult;
use domain::ports::forge::CiStatus;
use domain::repo::{ForgeId, RepoRef};
use domain::run::CommitId;
use domain::secret::Secret;
use domain::ticket::{Access, Account};
use jiff::{SignedDuration, Timestamp};
use tracing::debug;

pub use crate::check::{APP_PERMISSIONS, check_app, check_token, convert_manifest};

use crate::api::{Api, encode, other};
use crate::auth::{AppKey, Auth};
use crate::ci::Signal;
use crate::model::{Branch, BranchRule, CheckRun, CommitStatus, Permission, User};

#[derive(Debug, thiserror::Error)]
pub enum GithubError {
    #[error("the GitHub App private key is not a usable RSA key: {0}")]
    PrivateKey(jsonwebtoken::errors::Error),
    #[error("{0} is not an `owner/name` repository of GitHub")]
    ForeignRepo(RepoRef),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error("GitHub answered {status} to {url}: {message}")]
    Status {
        status: u16,
        url: String,
        message: String,
    },
    #[error("cannot decode GitHub's answer to {url}: {source}")]
    Decode {
        url: String,
        source: serde_json::Error,
    },
    #[error("the pull request #{number} is at {found}, not at the approved {expected}")]
    HeadMoved {
        number: u64,
        expected: CommitId,
        found: CommitId,
    },
    #[error("GitHub GraphQL: {0}")]
    GraphQl(String),
    #[error(transparent)]
    Draft(#[from] domain::ticket::DraftError),
}

/// The API of GitHub.
pub const API_URL: &str = "https://api.github.com";

/// What fournil acts on GitHub as.
pub enum Credential {
    /// A GitHub App, on the owners it is installed on.
    App {
        id: u64,
        /// The app's private key, in PEM.
        private_key: Secret,
    },
    /// A fine-grained personal access token.
    Token(Secret),
}

/// GitHub behind the forge ports, as one credential sees it.
pub struct GithubForge {
    forge: ForgeId,
    api: Api,
    /// The repositories whose `fournil::*` labels this process has made sure exist.
    labelled: Mutex<HashSet<RepoRef>>,
    /// When each commit was first found waiting on a required check that had not reported.
    first_seen: Mutex<HashMap<String, Timestamp>>,
}

/// How long `first_seen` remembers a commit: past any CI timeout an operator would set.
const FIRST_SEEN_RETENTION: SignedDuration = SignedDuration::from_hours(7 * 24);

/// A repository of this forge, split for the REST paths.
pub(crate) struct Location {
    pub(crate) owner: String,
    /// `/repos/<owner>/<name>`.
    pub(crate) base: String,
}

impl GithubForge {
    /// # Errors
    ///
    /// A private key that is not an RSA key in PEM, or an HTTP client that cannot be built.
    pub fn new(credential: Credential) -> Result<Self, GithubError> {
        Self::at(API_URL, credential)
    }

    pub(crate) fn at(api_url: &str, credential: Credential) -> Result<Self, GithubError> {
        let auth = match credential {
            Credential::App { id, private_key } => Auth::App {
                key: AppKey::new(id, &private_key)?,
                installations: tokio::sync::Mutex::default(),
            },
            Credential::Token(token) => Auth::Token(token),
        };
        Ok(Self {
            forge: ForgeId::github(),
            api: Api::new(api_url, auth)?,
            labelled: Mutex::default(),
            first_seen: Mutex::default(),
        })
    }

    pub(crate) fn locate(&self, repo: &RepoRef) -> PortResult<Location> {
        let foreign = || other(GithubError::ForeignRepo(repo.clone()));
        if repo.forge != self.forge {
            return Err(foreign());
        }
        match repo.path.split_once('/') {
            Some((owner, name)) if !owner.is_empty() && !name.is_empty() && !name.contains('/') => {
                Ok(Location {
                    owner: owner.to_owned(),
                    base: format!("/repos/{}/{}", encode(owner), encode(name)),
                })
            }
            _ => Err(foreign()),
        }
    }

    /// The access of `user` to the repository, `known` saving a request per account seen
    /// again. Bots never count as maintainers, fournil's own app included: what they label or
    /// answer is not a person's decision.
    pub(crate) async fn account(
        &self,
        at: &Location,
        user: &User,
        known: &mut HashMap<String, Access>,
    ) -> PortResult<Account> {
        // Before what is known by login: a bot's may be a person's too.
        let access = if user.is_bot() {
            Access::None
        } else if let Some(access) = known.get(&user.login) {
            *access
        } else {
            let access = self.access(at, user).await?;
            known.insert(user.login.clone(), access);
            access
        };
        Ok(Account {
            login: user.login.clone(),
            access,
        })
    }

    async fn access(&self, at: &Location, user: &User) -> PortResult<Access> {
        let path = format!(
            "{}/collaborators/{}/permission",
            at.base,
            encode(&user.login)
        );
        let permission: Option<Permission> = self.api.get_optional(&at.owner, &path).await?;
        let access = permission.map_or(Access::None, |p| access_of(&p));
        debug!(login = %user.login, ?access, "read an account's access");
        Ok(access)
    }

    /// The head of `branch` and the checks it requires, from its rulesets and its classic
    /// protection alike.
    pub(crate) async fn branch(
        &self,
        at: &Location,
        branch: &str,
    ) -> PortResult<(String, Vec<String>)> {
        let path = format!("{}/branches/{}", at.base, encode(branch));
        let found: Branch = self.api.get(&at.owner, &path).await?;
        let mut required: Vec<String> = found
            .protection
            .and_then(|p| p.required_status_checks)
            .map_or_default(|c| c.contexts);
        let path = format!("{}/rules/branches/{}", at.base, encode(branch));
        let rules: Vec<BranchRule> = self.api.list(&at.owner, &path).await?;
        for rule in rules.iter().filter(|r| r.kind == "required_status_checks") {
            let checks = rule
                .parameters
                .as_ref()
                .and_then(|p| p.get("required_status_checks"))
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten();
            required.extend(
                checks
                    .filter_map(|c| c.get("context")?.as_str())
                    .map(str::to_owned),
            );
        }
        required.sort();
        required.dedup();
        Ok((found.commit.sha, required))
    }

    /// The CI of `sha`, against the checks `branch` requires.
    pub(crate) async fn ci(&self, at: &Location, sha: &str, branch: &str) -> PortResult<CiStatus> {
        let (_, required) = self.branch(at, branch).await?;
        let runs: Vec<CheckRun> = self
            .api
            .list_in(
                &at.owner,
                &format!("{}/commits/{sha}/check-runs", at.base),
                "check_runs",
            )
            .await?;
        let statuses: Vec<CommitStatus> = self
            .api
            .list_in(
                &at.owner,
                &format!("{}/commits/{sha}/status", at.base),
                "statuses",
            )
            .await?;
        let signals: Vec<Signal> = runs
            .iter()
            .map(Signal::from)
            .chain(statuses.iter().map(Signal::from))
            .collect();
        let status = ci::fold(&signals, &required, self.first_seen(sha));
        debug!(
            sha,
            checks = signals.len(),
            required = required.len(),
            ?status,
            "read a commit's CI"
        );
        Ok(status)
    }

    fn first_seen(&self, sha: &str) -> Timestamp {
        let now = Timestamp::now();
        let mut seen = self
            .first_seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        seen.retain(|_, at| now.duration_since(*at) < FIRST_SEEN_RETENTION);
        *seen.entry(sha.to_owned()).or_insert(now)
    }
}

fn access_of(permission: &Permission) -> Access {
    match permission.role_name.as_str() {
        "admin" => Access::Admin,
        "maintain" | "write" => Access::Write,
        "triage" => Access::Triage,
        "read" => Access::Read,
        // A custom role: its base permission is all the legacy field tells.
        _ => match permission.permission.as_str() {
            "admin" => Access::Admin,
            "write" => Access::Write,
            "read" => Access::Read,
            _ => Access::None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_github_roles_to_access_levels() {
        let roles = [
            ("admin", "admin", Access::Admin),
            ("maintain", "write", Access::Write),
            ("write", "write", Access::Write),
            ("triage", "read", Access::Triage),
            ("read", "read", Access::Read),
            ("security-manager", "write", Access::Write),
            ("", "none", Access::None),
        ];

        for (role_name, permission, expected) in roles {
            let access = access_of(&Permission {
                permission: permission.into(),
                role_name: role_name.into(),
            });

            assert_eq!(access, expected, "{role_name}");
        }
    }
}
