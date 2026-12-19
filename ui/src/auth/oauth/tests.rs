use std::io::Write as _;

use wiremock::matchers::{body_string_contains, header, header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

fn provider(kind: LoginProviderKind, url: &str, secret: &tempfile::NamedTempFile) -> LoginProvider {
    LoginProvider {
        id: "sso".into(),
        kind,
        name: None,
        issuer: (kind == LoginProviderKind::Oidc).then(|| url.to_owned()),
        url: (kind != LoginProviderKind::Oidc).then(|| url.to_owned()),
        api_url: (kind == LoginProviderKind::Github).then(|| format!("{url}/api")),
        client_id: "fournil".into(),
        client_secret_file: secret.path().to_owned(),
    }
}

fn secret_file() -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    writeln!(file, "s3cr3t").unwrap();
    file
}

async fn discovery(server: &MockServer, auth_methods: &[&str]) {
    let base = server.uri();
    Mock::given(method("GET"))
        .and(path("/.well-known/openid-configuration"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "userinfo_endpoint": format!("{base}/userinfo"),
            "token_endpoint_auth_methods_supported": auth_methods,
        })))
        .mount(server)
        .await;
}

fn providers(config: LoginProvider) -> Providers {
    Providers::new(&[config], false).unwrap()
}

#[tokio::test]
async fn sends_the_browser_to_the_discovered_authorization_page_with_pkce() {
    let server = MockServer::start().await;
    discovery(&server, &[]).await;
    let secret = secret_file();
    let providers = providers(provider(LoginProviderKind::Oidc, &server.uri(), &secret));
    let sso = providers.get("sso").unwrap();

    let url = providers
        .authorization_url(
            sso,
            "https://ui.example/auth/sso/callback",
            "st4te",
            "ch4llenge",
        )
        .await
        .unwrap();

    let url = reqwest::Url::parse(&url).unwrap();
    assert_eq!(url.path(), "/authorize");
    let query: std::collections::BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["client_id"], "fournil");
    assert_eq!(query["state"], "st4te");
    assert_eq!(query["code_challenge"], "ch4llenge");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["scope"], "openid email profile");
}

#[tokio::test]
async fn reads_the_verified_email_and_the_subject_from_userinfo() {
    let server = MockServer::start().await;
    discovery(&server, &["client_secret_basic"]).await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(header_exists("authorization"))
        .and(body_string_contains("code_verifier=v3rifier"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token": "at"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/userinfo"))
        .and(header("authorization", "Bearer at"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "sub": "u-1", "email": "ada@acme.example", "email_verified": "true",
            "preferred_username": "ada",
        })))
        .mount(&server)
        .await;
    let secret = secret_file();
    let providers = providers(provider(LoginProviderKind::Oidc, &server.uri(), &secret));

    let account = providers
        .identify(
            providers.get("sso").unwrap(),
            &Secret::new("c0de"),
            "https://ui.example/auth/sso/callback",
            &Secret::new("v3rifier"),
        )
        .await
        .unwrap();

    assert_eq!(
        account,
        ProviderAccount {
            subject: "u-1".into(),
            handle: "ada".into(),
            verified_email: Some("ada@acme.example".into()),
        }
    );
}

#[tokio::test]
async fn keeps_no_email_the_provider_did_not_verify() {
    let server = MockServer::start().await;
    discovery(&server, &["client_secret_post"]).await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("client_secret=s3cr3t"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token": "at"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/userinfo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "sub": "u-1", "email": "ada@acme.example", "email_verified": false,
        })))
        .mount(&server)
        .await;
    let secret = secret_file();
    let providers = providers(provider(LoginProviderKind::Gitlab, &server.uri(), &secret));

    let account = providers
        .identify(
            providers.get("sso").unwrap(),
            &Secret::new("c0de"),
            "https://ui.example/auth/sso/callback",
            &Secret::new("v3rifier"),
        )
        .await
        .unwrap();

    assert_eq!(account.verified_email, None);
}

#[tokio::test]
async fn refuses_a_discovery_document_of_another_issuer() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/.well-known/openid-configuration"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "issuer": "https://evil.example",
            "authorization_endpoint": "https://evil.example/authorize",
            "token_endpoint": "https://evil.example/token",
            "userinfo_endpoint": "https://evil.example/userinfo",
        })))
        .mount(&server)
        .await;
    let secret = secret_file();
    let providers = providers(provider(LoginProviderKind::Oidc, &server.uri(), &secret));

    let url = providers
        .authorization_url(
            providers.get("sso").unwrap(),
            "https://ui.example/cb",
            "s",
            "c",
        )
        .await;

    assert!(matches!(url, Err(OAuthError::Issuer { .. })), "{url:?}");
}

#[tokio::test]
async fn refuses_a_discovered_endpoint_over_plain_http_in_production() {
    let server = MockServer::start().await;
    discovery(&server, &[]).await;
    let secret = secret_file();
    let mut config = provider(LoginProviderKind::Oidc, &server.uri(), &secret);
    config.issuer = Some(server.uri());
    let providers = Providers {
        https_only: true,
        ..Providers::new(&[config], false).unwrap()
    };

    let url = providers
        .authorization_url(
            providers.get("sso").unwrap(),
            "https://ui.example/cb",
            "s",
            "c",
        )
        .await;

    assert!(matches!(url, Err(OAuthError::NotHttps(_))), "{url:?}");
}

#[tokio::test]
async fn reports_a_code_the_provider_refuses() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"error": "bad_verification_code"})),
        )
        .mount(&server)
        .await;
    let secret = secret_file();
    let providers = providers(provider(LoginProviderKind::Github, &server.uri(), &secret));

    let account = providers
        .identify(
            providers.get("sso").unwrap(),
            &Secret::new("c0de"),
            "https://ui.example/cb",
            &Secret::new("v3rifier"),
        )
        .await;

    assert!(matches!(account, Err(OAuthError::Refused)), "{account:?}");
}

async fn github(server: &MockServer, emails: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .and(body_string_contains("client_secret=s3cr3t"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token": "gho_x"})),
        )
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/user"))
        .and(header("authorization", "Bearer gho_x"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": 42, "login": "ada"})),
        )
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/user/emails"))
        .respond_with(emails)
        .mount(server)
        .await;
}

async fn identify_on_github(server: &MockServer) -> ProviderAccount {
    let secret = secret_file();
    let providers = providers(provider(LoginProviderKind::Github, &server.uri(), &secret));
    providers
        .identify(
            providers.get("sso").unwrap(),
            &Secret::new("c0de"),
            "https://ui.example/cb",
            &Secret::new("v3rifier"),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn reads_the_github_account_by_its_id_with_its_primary_verified_email() {
    let server = MockServer::start().await;
    github(
        &server,
        ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"email": "old@acme.example", "primary": false, "verified": true},
            {"email": "ada@acme.example", "primary": true, "verified": true},
        ])),
    )
    .await;

    let account = identify_on_github(&server).await;

    assert_eq!(
        account,
        ProviderAccount {
            subject: "42".into(),
            handle: "ada".into(),
            verified_email: Some("ada@acme.example".into()),
        }
    );
}

#[tokio::test]
async fn keeps_no_github_email_that_is_unverified_or_unreadable() {
    for emails in [
        ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"email": "ada@acme.example", "primary": true, "verified": false},
        ])),
        ResponseTemplate::new(403),
    ] {
        let server = MockServer::start().await;
        github(&server, emails).await;

        let account = identify_on_github(&server).await;

        assert_eq!(account.verified_email, None);
    }
}

#[tokio::test]
async fn names_the_secret_file_it_cannot_read() {
    let config = LoginProvider {
        client_secret_file: "/nonexistent/sso".into(),
        ..provider(
            LoginProviderKind::Github,
            "https://github.com",
            &secret_file(),
        )
    };

    let providers = Providers::new(&[config], true);

    assert!(matches!(providers, Err(OAuthError::ClientSecret { .. })));
}
