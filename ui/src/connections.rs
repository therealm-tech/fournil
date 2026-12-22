//! Asking a forge what a connection's credential is, over HTTPS, following no redirect: a
//! forge's answer never sends the request, and the credential, elsewhere.

use std::time::Duration;

use domain::connection::{
    CheckFailure, ConnectionCheck, ConnectionKind, CreatedApp, CredentialFacts,
};
use domain::secret::Secret;

/// GitHub's REST API, which every GitHub token and app connection reaches.
const GITHUB_API: &str = "https://api.github.com";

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
                forge_github::check_token(&self.http, GITHUB_API, credential).await
            }
            (ConnectionKind::GitlabToken, _) => {
                forge_gitlab::check_token(&self.http, url, credential).await
            }
            (ConnectionKind::GithubApp, Some(app)) => {
                forge_github::check_app(&self.http, GITHUB_API, app, credential).await
            }
            (ConnectionKind::GithubApp, None) => Err(CheckFailure::Refused(
                "this GitHub App connection has no app id".to_owned(),
            )),
        }
    }

    async fn create_app(&self, code: &str) -> Result<CreatedApp, CheckFailure> {
        forge_github::convert_manifest(&self.http, GITHUB_API, code).await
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

    async fn create_app(&self, code: &str) -> Result<CreatedApp, CheckFailure> {
        match self {
            Self::Http(http) => http.create_app(code).await,
            #[cfg(test)]
            Self::Mock(mock) => mock.create_app(code).await,
        }
    }
}
