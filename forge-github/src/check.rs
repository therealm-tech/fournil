//! What GitHub says of a fine-grained personal access token: its owner and its expiry. A
//! classic token reaches everything its owner reaches, so it is refused.

mod app;

pub use app::{APP_PERMISSIONS, check_app, convert_manifest};
use domain::connection::{CheckFailure, CredentialFacts, MAX_ANSWER_BYTES};
use domain::secret::Secret;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, HeaderMap};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::api::rate_limited;

const FINE_GRAINED: &str = "github_pat_";
const EXPIRATION: &str = "github-authentication-token-expiration";

#[derive(Deserialize)]
struct CurrentUser {
    login: String,
}

/// Asks the GitHub API at `api_url` who owns `token`, and until when it holds.
///
/// # Errors
///
/// [`CheckFailure::Refused`] for a token that is not fine-grained or that GitHub refuses,
/// [`CheckFailure::Unreachable`] when the API does not answer as GitHub does.
pub async fn check_token(
    http: &reqwest::Client,
    api_url: &str,
    token: &Secret,
) -> Result<CredentialFacts, CheckFailure> {
    if !token.expose().starts_with(FINE_GRAINED) {
        return Err(CheckFailure::Refused(
            "use a fine-grained personal access token, which starts with `github_pat_`".to_owned(),
        ));
    }
    let response = http
        .get(format!("{}/user", api_url.trim_end_matches('/')))
        .bearer_auth(token.expose())
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|error| {
            tracing::info!(error = %error.without_url(), "GitHub did not answer a token check");
            CheckFailure::Unreachable("GitHub did not answer".to_owned())
        })?;
    match response.status() {
        status if status.is_success() => {
            let expires_at = expiration(response.headers())?;
            let user: CurrentUser = bounded_json(response).await.ok_or_else(|| {
                CheckFailure::Unreachable("the API does not answer as GitHub does".to_owned())
            })?;
            CredentialFacts {
                account: user.login,
                scopes: Vec::new(),
                expires_at,
            }
            .bounded()
        }
        status @ (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
            if !rate_limited(status, response.headers()) =>
        {
            Err(CheckFailure::Refused(
                "GitHub refused this token".to_owned(),
            ))
        }
        status => {
            tracing::info!(%status, "GitHub failed a token check");
            Err(CheckFailure::Unreachable(format!(
                "GitHub answered {status}"
            )))
        }
    }
}

/// The expiry GitHub states in a header, such as `2027-01-20 12:00:00 UTC` or with an offset
/// such as `+0100`; none for a token without one.
fn expiration(headers: &HeaderMap) -> Result<Option<jiff::Timestamp>, CheckFailure> {
    let Some(value) = headers.get(EXPIRATION) else {
        return Ok(None);
    };
    let unreadable = || CheckFailure::Unreachable("GitHub gave an unreadable expiry".to_owned());
    let value = value.to_str().map_err(|_| unreadable())?.trim();
    let value = value
        .strip_suffix(" UTC")
        .map_or_else(|| value.to_owned(), |at| format!("{at} +0000"));
    jiff::fmt::strtime::parse("%Y-%m-%d %H:%M:%S %z", &value)
        .and_then(|parsed| parsed.to_timestamp())
        .map(Some)
        .map_err(|_| unreadable())
}

/// The JSON of `response`, read no further than [`MAX_ANSWER_BYTES`].
pub(crate) async fn bounded_json<T: DeserializeOwned>(
    mut response: reqwest::Response,
) -> Option<T> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_ANSWER_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const TOKEN: &str = "github_pat_11ABC_secret";

    async fn github(expiration: Option<&str>) -> MockServer {
        let server = MockServer::start().await;
        let mut answer = ResponseTemplate::new(200).set_body_json(json!({ "login": "ada" }));
        if let Some(expiration) = expiration {
            answer = answer.insert_header(EXPIRATION, expiration);
        }
        Mock::given(method("GET"))
            .and(path("/user"))
            .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
            .respond_with(answer)
            .mount(&server)
            .await;
        server
    }

    async fn check(server: &MockServer, token: &str) -> Result<CredentialFacts, CheckFailure> {
        check_token(&reqwest::Client::new(), &server.uri(), &Secret::new(token)).await
    }

    #[tokio::test]
    async fn reads_the_owner_and_the_expiry_in_utc() {
        let server = github(Some("2027-01-20 12:00:00 UTC")).await;

        let facts = check(&server, TOKEN).await;

        assert_eq!(
            facts,
            Ok(CredentialFacts {
                account: "ada".to_owned(),
                scopes: Vec::new(),
                expires_at: Some("2027-01-20T12:00:00Z".parse().unwrap()),
            })
        );
    }

    #[tokio::test]
    async fn reads_an_expiry_given_with_an_offset() {
        let server = github(Some("2027-01-20 12:00:00 +0100")).await;

        let facts = check(&server, TOKEN).await.unwrap();

        assert_eq!(
            facts.expires_at,
            Some("2027-01-20T11:00:00Z".parse().unwrap())
        );
    }

    #[tokio::test]
    async fn reads_no_expiry_for_a_token_that_never_expires() {
        let server = github(None).await;

        let facts = check(&server, TOKEN).await.unwrap();

        assert_eq!(facts.expires_at, None);
    }

    #[tokio::test]
    async fn refuses_a_classic_token_without_asking_github() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;

        let facts = check(&server, "ghp_classic").await;

        assert!(matches!(facts, Err(CheckFailure::Refused(_))), "{facts:?}");
    }

    #[tokio::test]
    async fn refuses_no_token_when_github_says_it_is_asked_too_much() {
        let server = MockServer::start().await;
        let limited = ResponseTemplate::new(403).insert_header("x-ratelimit-remaining", "0");
        Mock::given(method("GET"))
            .respond_with(limited)
            .mount(&server)
            .await;

        let facts = check(&server, TOKEN).await;

        assert!(
            matches!(facts, Err(CheckFailure::Unreachable(_))),
            "{facts:?}"
        );
    }

    #[tokio::test]
    async fn refuses_a_token_github_does_not_know() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let facts = check(&server, TOKEN).await;

        assert!(matches!(facts, Err(CheckFailure::Refused(_))), "{facts:?}");
    }

    #[tokio::test]
    async fn knows_nothing_of_a_token_when_github_fails() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(502))
            .mount(&server)
            .await;

        let facts = check(&server, TOKEN).await;

        assert!(
            matches!(facts, Err(CheckFailure::Unreachable(_))),
            "{facts:?}"
        );
    }
}
