//! Asking a forge what a connection's credential is, over HTTPS, following no redirect: a
//! forge's answer never sends the request, and the credential, elsewhere.

use std::time::Duration;

use domain::connection::{
    CheckFailure, ConnectionCheck, ConnectionKind, CreatedApp, CredentialFacts, MAX_REPOSITORIES,
    ReachableRepository,
};
use domain::ports::PortError;
use domain::repo::ForgeId;
use domain::secret::Secret;
use forge_github::{API_URL, Credential, GithubForge};
use forge_gitlab::GitlabForge;

#[derive(Debug, Clone)]
pub struct HttpConnectionCheck {
    http: reqwest::Client,
}

impl HttpConnectionCheck {
    /// # Errors
    ///
    /// The HTTP client cannot be built.
    pub fn new() -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("fournil/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self { http })
    }
}

impl ConnectionCheck for HttpConnectionCheck {
    async fn check(
        &self,
        kind: ConnectionKind,
        url: &str,
        app: Option<u64>,
        credential: &Secret,
    ) -> Result<CredentialFacts, CheckFailure> {
        match (kind, app) {
            (ConnectionKind::GithubToken, _) => {
                forge_github::check_token(&self.http, API_URL, credential).await
            }
            (ConnectionKind::GitlabToken, _) => {
                forge_gitlab::check_token(&self.http, url, credential).await
            }
            (ConnectionKind::GithubApp, Some(app)) => {
                forge_github::check_app(&self.http, API_URL, app, credential).await
            }
            (ConnectionKind::GithubApp, None) => Err(no_app_id()),
        }
    }

    async fn repositories(
        &self,
        kind: ConnectionKind,
        url: &str,
        app: Option<u64>,
        credential: &Secret,
    ) -> Result<Vec<ReachableRepository>, CheckFailure> {
        let credential = credential.clone();
        let github = match (kind, app) {
            (ConnectionKind::GitlabToken, _) => {
                let forge = ForgeId::at(url).ok_or_else(|| {
                    CheckFailure::Refused("this address is no GitLab instance's".to_owned())
                })?;
                let forge = GitlabForge::new(forge, credential).map_err(refused)?;
                return forge.reachable(MAX_REPOSITORIES).await.map_err(failure);
            }
            (ConnectionKind::GithubToken, _) => Credential::Token(credential),
            (ConnectionKind::GithubApp, Some(id)) => Credential::App {
                id,
                private_key: credential,
            },
            (ConnectionKind::GithubApp, None) => return Err(no_app_id()),
        };
        let forge = GithubForge::new(github).map_err(refused)?;
        forge.reachable(MAX_REPOSITORIES).await.map_err(failure)
    }

    async fn create_app(&self, code: &str) -> Result<CreatedApp, CheckFailure> {
        forge_github::convert_manifest(&self.http, API_URL, code).await
    }
}

fn no_app_id() -> CheckFailure {
    CheckFailure::Refused("this GitHub App connection has no app id".to_owned())
}

fn refused(error: impl std::error::Error) -> CheckFailure {
    CheckFailure::Refused(error.to_string())
}

fn failure(error: PortError) -> CheckFailure {
    match error {
        PortError::Denied(reason) => CheckFailure::Refused(reason),
        error => CheckFailure::Unreachable(error.to_string()),
    }
}

/// The checks the API runs: over HTTPS, or a test's mock.
#[derive(Debug)]
pub enum ForgeChecker {
    Http(HttpConnectionCheck),
    #[cfg(test)]
    Mock(domain::connection::MockConnectionCheck),
}

impl ConnectionCheck for ForgeChecker {
    async fn check(
        &self,
        kind: ConnectionKind,
        url: &str,
        app: Option<u64>,
        credential: &Secret,
    ) -> Result<CredentialFacts, CheckFailure> {
        match self {
            Self::Http(http) => http.check(kind, url, app, credential).await,
            #[cfg(test)]
            Self::Mock(mock) => mock.check(kind, url, app, credential).await,
        }
    }

    async fn repositories(
        &self,
        kind: ConnectionKind,
        url: &str,
        app: Option<u64>,
        credential: &Secret,
    ) -> Result<Vec<ReachableRepository>, CheckFailure> {
        match self {
            Self::Http(http) => http.repositories(kind, url, app, credential).await,
            #[cfg(test)]
            Self::Mock(mock) => mock.repositories(kind, url, app, credential).await,
        }
    }

    async fn create_app(&self, code: &str) -> Result<CreatedApp, CheckFailure> {
        match self {
            Self::Http(http) => http.create_app(code).await,
            #[cfg(test)]
            Self::Mock(mock) => mock.create_app(code).await,
        }
    }
}
