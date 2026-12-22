//! What GitLab says of an access token: the account it acts as, its scopes and its expiry.

use domain::connection::{CheckFailure, CredentialFacts, MAX_ANSWER_BYTES};
use domain::secret::Secret;
use reqwest::StatusCode;
use reqwest::header::HeaderValue;
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// The scope every call of the adapter needs, git over HTTPS included.
const API_SCOPE: &str = "api";

#[derive(Deserialize)]
struct TokenSelf {
    scopes: Vec<String>,
    expires_at: Option<jiff::civil::Date>,
    active: bool,
    revoked: bool,
}

#[derive(Deserialize)]
struct CurrentUser {
    username: String,
}

/// Asks the GitLab instance at `instance_url` what `token` is, refusing one without the `api`
/// scope, revoked or no longer active.
///
/// # Errors
///
/// [`CheckFailure::Refused`] for a token GitLab refuses or fournil cannot use,
/// [`CheckFailure::Unreachable`] when the instance does not answer as GitLab does.
pub async fn check_token(
    http: &reqwest::Client,
    instance_url: &str,
    token: &Secret,
) -> Result<CredentialFacts, CheckFailure> {
    let api = format!("{}/api/v4", instance_url.trim_end_matches('/'));
    let found: TokenSelf = get(http, &format!("{api}/personal_access_tokens/self"), token).await?;
    if found.revoked || !found.active {
        return Err(CheckFailure::Refused(
            "GitLab says this token is revoked or no longer active".to_owned(),
        ));
    }
    if !found.scopes.iter().any(|s| s == API_SCOPE) {
        return Err(CheckFailure::Refused(
            "this token lacks the `api` scope".to_owned(),
        ));
    }
    let user: CurrentUser = get(http, &format!("{api}/user"), token).await?;
    let expires_at = found
        .expires_at
        .map(|date| {
            jiff::tz::TimeZone::UTC.to_timestamp(date.to_datetime(jiff::civil::Time::midnight()))
        })
        .transpose()
        .map_err(|_| CheckFailure::Unreachable("GitLab gave an expiry out of range".to_owned()))?;
    CredentialFacts {
        account: user.username,
        scopes: found.scopes,
        expires_at,
    }
    .bounded()
}

async fn get<T: DeserializeOwned>(
    http: &reqwest::Client,
    url: &str,
    token: &Secret,
) -> Result<T, CheckFailure> {
    let mut private_token = HeaderValue::from_str(token.expose())
        .map_err(|_| CheckFailure::Refused("this is not a GitLab token".to_owned()))?;
    private_token.set_sensitive(true);
    let response = http
        .get(url)
        .header("PRIVATE-TOKEN", private_token)
        .send()
        .await
        .map_err(|error| {
            tracing::info!(error = %error.without_url(), "a GitLab instance did not answer a token check");
            CheckFailure::Unreachable("the GitLab instance did not answer".to_owned())
        })?;
    match response.status() {
        status if status.is_success() => bounded_json(response).await.ok_or_else(|| {
            CheckFailure::Unreachable("the instance does not answer as GitLab does".to_owned())
        }),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(CheckFailure::Refused(
            "GitLab refused this token".to_owned(),
        )),
        status => {
            tracing::info!(%status, "a GitLab instance failed a token check");
            Err(CheckFailure::Unreachable(format!(
                "GitLab answered {status}"
            )))
        }
    }
}

/// The JSON of `response`, read no further than [`MAX_ANSWER_BYTES`].
async fn bounded_json<T: DeserializeOwned>(mut response: reqwest::Response) -> Option<T> {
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

    const TOKEN: &str = "glpat-secret";

    async fn gitlab(token: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/personal_access_tokens/self"))
            .and(header("PRIVATE-TOKEN", TOKEN))
            .respond_with(ResponseTemplate::new(200).set_body_json(token))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .and(header("PRIVATE-TOKEN", TOKEN))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "username": "project_7_bot" })),
            )
            .mount(&server)
            .await;
        server
    }

    fn token(scopes: &[&str], expires_at: Option<&str>) -> serde_json::Value {
        json!({ "scopes": scopes, "expires_at": expires_at, "active": true, "revoked": false })
    }

    async fn check(server: &MockServer) -> Result<CredentialFacts, CheckFailure> {
        check_token(&reqwest::Client::new(), &server.uri(), &Secret::new(TOKEN)).await
    }

    #[tokio::test]
    async fn reads_the_bot_its_scopes_and_its_expiry_at_midnight_utc() {
        let server = gitlab(token(&["api", "read_repository"], Some("2027-01-20"))).await;

        let facts = check(&server).await;

        assert_eq!(
            facts,
            Ok(CredentialFacts {
                account: "project_7_bot".to_owned(),
                scopes: vec!["api".to_owned(), "read_repository".to_owned()],
                expires_at: Some("2027-01-20T00:00:00Z".parse().unwrap()),
            })
        );
    }

    #[tokio::test]
    async fn reads_no_expiry_for_a_token_that_never_expires() {
        let server = gitlab(token(&["api"], None)).await;

        let facts = check(&server).await.unwrap();

        assert_eq!(facts.expires_at, None);
    }

    #[tokio::test]
    async fn reads_no_answer_past_64_kib() {
        let mut huge = token(&["api"], None);
        huge["padding"] = json!("x".repeat(MAX_ANSWER_BYTES));
        let server = gitlab(huge).await;

        let facts = check(&server).await;

        assert!(
            matches!(facts, Err(CheckFailure::Unreachable(_))),
            "{facts:?}"
        );
    }

    #[tokio::test]
    async fn refuses_a_token_without_the_api_scope() {
        let server = gitlab(token(&["read_api", "write_repository"], None)).await;

        let facts = check(&server).await;

        assert!(
            matches!(&facts, Err(CheckFailure::Refused(reason)) if reason.contains("`api`")),
            "{facts:?}"
        );
    }

    #[tokio::test]
    async fn refuses_a_revoked_token() {
        let server = gitlab(json!({
            "scopes": ["api"], "expires_at": null, "active": false, "revoked": true
        }))
        .await;

        let facts = check(&server).await;

        assert!(matches!(facts, Err(CheckFailure::Refused(_))), "{facts:?}");
    }

    #[tokio::test]
    async fn refuses_a_token_gitlab_does_not_know() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let facts = check(&server).await;

        assert!(matches!(facts, Err(CheckFailure::Refused(_))), "{facts:?}");
    }

    #[tokio::test]
    async fn knows_nothing_of_a_token_when_the_instance_fails() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;

        let facts = check(&server).await;

        assert!(
            matches!(facts, Err(CheckFailure::Unreachable(_))),
            "{facts:?}"
        );
    }
}
