//! Asking a forge what a connection's credential is, over HTTPS, following no redirect: a
//! forge's answer never sends the request, and the credential, elsewhere.

use std::time::Duration;

use domain::connection::{CheckFailure, ConnectionCheck, ConnectionKind, CredentialFacts};
use domain::secret::Secret;

/// GitHub's REST API, which every GitHub token connection reaches.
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
        credential: &Secret,
    ) -> Result<CredentialFacts, CheckFailure> {
        match kind {
            ConnectionKind::GithubToken => {
                forge_github::check_token(&self.http, GITHUB_API, credential).await
            }
            ConnectionKind::GitlabToken => {
                forge_gitlab::check_token(&self.http, url, credential).await
            }
        }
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
        credential: &Secret,
    ) -> Result<CredentialFacts, CheckFailure> {
        match self {
            Self::Http(http) => http.check(kind, url, credential).await,
            #[cfg(test)]
            Self::Mock(mock) => mock.check(kind, url, credential).await,
        }
    }
}
