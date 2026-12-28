//! A GitHub App a workspace creates for itself through a manifest: turning the code GitHub
//! hands back into the app's private key, and asking GitHub, as the app, what it may do.

use std::collections::BTreeMap;

use domain::connection::{CheckFailure, CreatedApp, CredentialFacts};
use domain::secret::Secret;
use jiff::Timestamp;
use reqwest::StatusCode;
use reqwest::header::ACCEPT;
use serde::Deserialize;

use super::bounded_json;
use crate::api::rate_limited;
use crate::auth::AppKey;

/// What the adapter does on a repository: what the app's manifest asks, and what a check
/// requires of the app. `read` is met by `write`.
pub const APP_PERMISSIONS: [(&str, &str); 8] = [
    ("actions", "write"),
    ("checks", "read"),
    ("contents", "write"),
    ("issues", "write"),
    ("metadata", "read"),
    ("pull_requests", "write"),
    ("statuses", "read"),
    ("workflows", "write"),
];

#[derive(Deserialize)]
struct Conversion {
    id: u64,
    slug: String,
    pem: String,
}

#[derive(Deserialize)]
struct App {
    slug: String,
    #[serde(default)]
    permissions: BTreeMap<String, String>,
}

/// Turns the one-time `code` GitHub's manifest flow hands back into the app it created.
///
/// # Errors
///
/// [`CheckFailure::Refused`] for a code GitHub does not know, has already turned, or that is
/// no code at all; [`CheckFailure::Unreachable`] when GitHub does not answer as it does.
pub async fn convert_manifest(
    http: &reqwest::Client,
    api_url: &str,
    code: &str,
) -> Result<CreatedApp, CheckFailure> {
    if code.is_empty() || code.len() > 100 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(CheckFailure::Refused("this is no manifest code".to_owned()));
    }
    let response = http
        .post(format!(
            "{}/app-manifests/{code}/conversions",
            api_url.trim_end_matches('/')
        ))
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|error| {
            tracing::info!(error = %error.without_url(), "GitHub did not answer a manifest conversion");
            CheckFailure::Unreachable("GitHub did not answer".to_owned())
        })?;
    match response.status() {
        status if status.is_success() => {
            let created: Conversion = bounded_json(response).await.ok_or_else(|| {
                CheckFailure::Unreachable("the API does not answer as GitHub does".to_owned())
            })?;
            Ok(CreatedApp {
                id: created.id,
                slug: created.slug,
                private_key: Secret::new(created.pem),
            })
        }
        StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => Err(CheckFailure::Refused(
            "GitHub no longer holds this manifest code: create the app again".to_owned(),
        )),
        status => {
            tracing::info!(%status, "GitHub failed a manifest conversion");
            Err(CheckFailure::Unreachable(format!(
                "GitHub answered {status}"
            )))
        }
    }
}

/// Asks GitHub, as the app `app_id` signing with `private_key`, what it is and what it may do.
///
/// # Errors
///
/// [`CheckFailure::Refused`] for a key that is not the app's, an app GitHub does not know, or
/// one lacking a permission of [`APP_PERMISSIONS`]; [`CheckFailure::Unreachable`] when GitHub
/// does not answer as it does.
pub async fn check_app(
    http: &reqwest::Client,
    api_url: &str,
    app_id: u64,
    private_key: &Secret,
) -> Result<CredentialFacts, CheckFailure> {
    let jwt = AppKey::new(app_id, private_key)
        .and_then(|key| key.jwt(Timestamp::now()))
        .map_err(|_| CheckFailure::Refused("this is not an RSA private key".to_owned()))?;
    let response = http
        .get(format!("{}/app", api_url.trim_end_matches('/')))
        .bearer_auth(jwt.expose())
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|error| {
            tracing::info!(error = %error.without_url(), "GitHub did not answer an app check");
            CheckFailure::Unreachable("GitHub did not answer".to_owned())
        })?;
    let app: App = match response.status() {
        status if status.is_success() => bounded_json(response).await.ok_or_else(|| {
            CheckFailure::Unreachable("the API does not answer as GitHub does".to_owned())
        })?,
        status @ (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND)
            if !rate_limited(status, response.headers()) =>
        {
            return Err(CheckFailure::Refused(
                "GitHub refused this app's key".to_owned(),
            ));
        }
        status => {
            tracing::info!(%status, "GitHub failed an app check");
            return Err(CheckFailure::Unreachable(format!(
                "GitHub answered {status}"
            )));
        }
    };
    let missing: Vec<&str> = APP_PERMISSIONS
        .iter()
        .filter(|(name, level)| !grants(app.permissions.get(*name), level))
        .map(|(name, _)| *name)
        .collect();
    if !missing.is_empty() {
        return Err(CheckFailure::Refused(format!(
            "the app lacks permissions: {}",
            missing.join(", ")
        )));
    }
    CredentialFacts {
        account: app.slug,
        scopes: Vec::new(),
        expires_at: None,
    }
    .bounded()
}

fn grants(granted: Option<&String>, needed: &str) -> bool {
    match granted.map(String::as_str) {
        Some("write" | "admin") => true,
        Some("read") => needed == "read",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::auth::tests::test_private_key;

    fn permissions(except: &str) -> serde_json::Value {
        APP_PERMISSIONS
            .iter()
            .filter(|(name, _)| *name != except)
            .map(|(name, level)| ((*name).to_owned(), json!(level)))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    async fn github(permissions: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "slug": "fournil-acme", "permissions": permissions })),
            )
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn refuses_no_key_when_github_says_it_is_asked_too_much() {
        let server = MockServer::start().await;
        let limited = ResponseTemplate::new(403).insert_header("retry-after", "60");
        Mock::given(method("GET"))
            .respond_with(limited)
            .mount(&server)
            .await;

        let facts = check_app(
            &reqwest::Client::new(),
            &server.uri(),
            7,
            &test_private_key(),
        )
        .await;

        assert!(
            matches!(facts, Err(CheckFailure::Unreachable(_))),
            "{facts:?}"
        );
    }

    #[tokio::test]
    async fn names_the_app_by_its_slug() {
        let server = github(permissions("")).await;

        let facts = check_app(
            &reqwest::Client::new(),
            &server.uri(),
            7,
            &test_private_key(),
        )
        .await;

        assert_eq!(facts.map(|f| f.account), Ok("fournil-acme".to_owned()));
    }

    #[tokio::test]
    async fn refuses_an_app_without_a_permission_the_adapter_uses() {
        let server = github(permissions("pull_requests")).await;

        let facts = check_app(
            &reqwest::Client::new(),
            &server.uri(),
            7,
            &test_private_key(),
        )
        .await;

        assert_eq!(
            facts,
            Err(CheckFailure::Refused(
                "the app lacks permissions: pull_requests".to_owned()
            ))
        );
    }

    #[tokio::test]
    async fn refuses_a_key_that_is_no_private_key_without_asking_github() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;

        let facts = check_app(
            &reqwest::Client::new(),
            &server.uri(),
            7,
            &Secret::new("not a key"),
        )
        .await;

        assert!(matches!(facts, Err(CheckFailure::Refused(_))), "{facts:?}");
    }

    #[tokio::test]
    async fn turns_a_manifest_code_into_the_app_and_its_key() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app-manifests/a1b2c3/conversions"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 7, "slug": "fournil-acme", "pem": "app-private-key-pem",
                "webhook_secret": null, "client_id": "Iv1", "client_secret": "shh",
            })))
            .mount(&server)
            .await;

        let created = convert_manifest(&reqwest::Client::new(), &server.uri(), "a1b2c3")
            .await
            .unwrap_or_else(|_| panic!("no app"));

        assert_eq!(
            (
                created.id,
                created.slug.as_str(),
                created.private_key.expose()
            ),
            (7, "fournil-acme", "app-private-key-pem")
        );
    }

    #[tokio::test]
    async fn sends_no_code_that_could_leave_its_path() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201))
            .expect(0)
            .mount(&server)
            .await;

        let created = convert_manifest(&reqwest::Client::new(), &server.uri(), "../../user").await;

        assert!(matches!(created, Err(CheckFailure::Refused(_))));
    }

    #[tokio::test]
    async fn refuses_a_code_github_already_turned() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let created = convert_manifest(&reqwest::Client::new(), &server.uri(), "a1b2c3").await;

        assert!(matches!(created, Err(CheckFailure::Refused(_))));
    }
}
