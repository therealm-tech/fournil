//! A workspace's forge connections: the credential each reaches a forge with, what fournil
//! learns of it by asking the forge, and when to warn that it expires.

use std::future::Future;

use crate::secret::Secret;

/// The web address of GitHub, the only GitHub a token or app connection reaches.
pub const GITHUB_URL: &str = "https://github.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionKind {
    /// A GitHub fine-grained personal access token.
    GithubToken,
    /// A GitLab access token with the `api` scope, on an instance.
    GitlabToken,
    /// A GitHub App the workspace created for itself: its private key, and its id beside it.
    GithubApp,
}

/// What the forge says of a credential it accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialFacts {
    /// The account the credential acts as: its owner, or a GitLab project or group bot.
    pub account: String,
    /// The scopes GitLab grants it; GitHub tells none of a fine-grained token.
    pub scopes: Vec<String>,
    /// `None` for a credential that never expires.
    pub expires_at: Option<jiff::Timestamp>,
}

/// A repository a credential reaches, which its workspace may attach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachableRepository {
    pub path: String,
    /// Whether the credential's owner administers it on the forge, which having fournil manage it
    /// takes: its real administrator can then always take it back.
    pub administered: bool,
}

/// The most repositories listed of one connection.
pub const MAX_REPOSITORIES: usize = 5000;

/// The GitHub App GitHub created from a workspace's manifest, with the only copy of its private
/// key.
pub struct CreatedApp {
    pub id: u64,
    pub slug: String,
    pub private_key: Secret,
}

/// The most a forge's answer to a check may weigh: an instance the operator allows can still
/// answer with anything.
pub const MAX_ANSWER_BYTES: usize = 64 * 1024;
const MAX_ACCOUNT_BYTES: usize = 255;
const MAX_SCOPES: usize = 32;
const MAX_SCOPE_BYTES: usize = 64;

impl CredentialFacts {
    /// These facts, when they fit what the UI shows and the webhooks post.
    ///
    /// # Errors
    ///
    /// [`CheckFailure::Unreachable`] for an empty or overlong account, or too many or overlong
    /// scopes: no forge answers so.
    pub fn bounded(self) -> Result<Self, CheckFailure> {
        let fits = !self.account.is_empty()
            && self.account.len() <= MAX_ACCOUNT_BYTES
            && self.scopes.len() <= MAX_SCOPES
            && self
                .scopes
                .iter()
                .all(|scope| scope.len() <= MAX_SCOPE_BYTES);
        if fits {
            Ok(self)
        } else {
            Err(CheckFailure::Unreachable(
                "the forge described the token as no forge does".to_owned(),
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckFailure {
    /// The forge refused the credential, or it lacks what fournil needs: it cannot serve.
    #[error("{0}")]
    Refused(String),
    /// The forge did not answer, or not as expected: nothing is known of the credential.
    #[error("{0}")]
    Unreachable(String),
}

/// Asks a forge what a credential is.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait ConnectionCheck: Send + Sync {
    /// `url` is the forge's web address: [`GITHUB_URL`], or the GitLab instance's. `app` is
    /// the id of a GitHub App, whose private key `credential` is; `None` for a token.
    fn check(
        &self,
        kind: ConnectionKind,
        url: &str,
        app: Option<u64>,
        credential: &Secret,
    ) -> impl Future<Output = Result<CredentialFacts, CheckFailure>> + Send;

    /// The repositories `credential` reaches, archived ones aside, up to [`MAX_REPOSITORIES`].
    fn repositories(
        &self,
        kind: ConnectionKind,
        url: &str,
        app: Option<u64>,
        credential: &Secret,
    ) -> impl Future<Output = Result<Vec<ReachableRepository>, CheckFailure>> + Send;

    /// Turns the one-time `code` GitHub's manifest flow hands back into the app it created.
    fn create_app(
        &self,
        code: &str,
    ) -> impl Future<Output = Result<CreatedApp, CheckFailure>> + Send;
}

/// The days before its expiry at which a connection warns, the earliest first: each once.
pub const WARNINGS: [u8; 2] = [14, 3];

/// The warning a connection expiring at `expires_at` owes at `now`, having last given `given`:
/// the latest threshold crossed, when it is closer than `given`.
#[must_use]
pub fn warning_due(
    expires_at: jiff::Timestamp,
    now: jiff::Timestamp,
    given: Option<u8>,
) -> Option<u8> {
    let left = expires_at.duration_since(now);
    let crossed = WARNINGS
        .iter()
        .copied()
        .rfind(|days| left <= jiff::SignedDuration::from_hours(24 * i64::from(*days)))?;
    match given {
        Some(given) if given <= crossed => None,
        _ => Some(crossed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: i64) -> jiff::Timestamp {
        jiff::Timestamp::UNIX_EPOCH + jiff::SignedDuration::from_hours(24 * day)
    }

    #[test]
    fn refuses_an_account_no_forge_names() {
        let facts = CredentialFacts {
            account: "a".repeat(256),
            scopes: Vec::new(),
            expires_at: None,
        };

        let bounded = facts.bounded();

        assert!(matches!(bounded, Err(CheckFailure::Unreachable(_))));
    }

    #[test]
    fn refuses_more_scopes_than_a_forge_grants() {
        let facts = CredentialFacts {
            account: "bot".to_owned(),
            scopes: vec!["api".to_owned(); 33],
            expires_at: None,
        };

        let bounded = facts.bounded();

        assert!(matches!(bounded, Err(CheckFailure::Unreachable(_))));
    }

    #[test]
    fn owes_nothing_more_than_14_days_ahead() {
        let due = warning_due(at(30), at(15), None);

        assert_eq!(due, None);
    }

    #[test]
    fn owes_the_14_day_warning_from_14_days_ahead() {
        let due = warning_due(at(30), at(16), None);

        assert_eq!(due, Some(14));
    }

    #[test]
    fn owes_the_3_day_warning_once_the_14_day_one_is_given() {
        let due = warning_due(at(30), at(27), Some(14));

        assert_eq!(due, Some(3));
    }

    #[test]
    fn owes_only_the_3_day_warning_when_first_seen_that_close() {
        let due = warning_due(at(30), at(28), None);

        assert_eq!(due, Some(3));
    }

    #[test]
    fn owes_no_warning_twice() {
        let due = [(at(20), Some(14)), (at(29), Some(3)), (at(31), Some(3))]
            .map(|(now, given)| warning_due(at(30), now, given));

        assert_eq!(due, [None, None, None]);
    }
}
