use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::header::{LOCATION, SET_COOKIE};
use axum::http::{Request, Response, StatusCode};
use domain::config::{ForgeConfig, OAuthClient, ProjectConfig, RepositoryConfig};
use domain::ports::artifacts::ArtifactStore as _;
use domain::ports::forge::RepositoryInfo;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::*;
use crate::AuthMode;
use crate::access::Gate;
use crate::forge::tests::MockForge;
use crate::state::AppState;

const PUBLIC_URL: &str = "https://ui.example";
const MASTER_KEY: [u8; 32] = [9; 32];
const TOKEN: &str = "ghu_person_token";
const CODE: &str = "the-forge-code";
const CLIENT_SECRET: &str = "the-client-secret";

fn ada() -> ForgeAccount {
    ForgeAccount {
        forge: ForgeId("github".into()),
        id: 42,
        login: "ada".into(),
    }
}

fn shop() -> RepoRef {
    RepoRef::new("github", "acme/shop")
}

/// The UI under `--auth forge`, with OAuth clients on `github` and on `corp`, a GitLab forge
/// holding the project `infra`.
struct Ui {
    dir: tempfile::TempDir,
    app: axum::Router,
    auth: Arc<ForgeAuth<MockForge>>,
    state: AppState,
}

impl Ui {
    fn new(accounts: MockForge) -> Self {
        Self::allowing(accounts, &[])
    }

    fn allowing(accounts: MockForge, origins: &[&str]) -> Self {
        Self::at(accounts, origins, PUBLIC_URL)
    }

    fn at(accounts: MockForge, origins: &[&str], public_url: &str) -> Self {
        Self::reading_context(
            naming_as_asked(accounts),
            origins,
            public_url,
            "acme/shop",
            Vec::new(),
        )
    }

    /// The UI, the project `shop` reading `context` besides its repositories, the first of
    /// which the configuration names `shop`.
    fn reading_context(
        accounts: MockForge,
        origins: &[&str],
        public_url: &str,
        shop: &str,
        context: Vec<RepoPattern>,
    ) -> Self {
        Self::built(
            accounts,
            origins,
            public_url,
            shop,
            context,
            Some(MASTER_KEY.as_slice()),
            |_| {},
        )
    }

    /// The UI, its session key `master` or one drawn at start-up, its configuration changed by
    /// `configure` last.
    fn built(
        accounts: MockForge,
        origins: &[&str],
        public_url: &str,
        shop: &str,
        context: Vec<RepoPattern>,
        master: Option<&[u8]>,
        configure: impl FnOnce(&mut domain::config::OperatorConfig),
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("client-secret");
        std::fs::write(&secret, format!("{CLIENT_SECRET}\n")).unwrap();
        let key = master.map(|master| {
            let key = dir.path().join("session.key");
            std::fs::write(&key, master).unwrap();
            key
        });
        let mut config = crate::testing::config(dir.path());
        config.projects[0].context = context;
        config.projects[0].repositories[0] =
            serde_json::from_value(json!({"forge": "github", "path": shop})).unwrap();
        config.forges.insert(
            ForgeId("corp".into()),
            ForgeConfig::Gitlab {
                url: "https://gitlab.corp.example".into(),
                token_file: "/t".into(),
            },
        );
        config.projects.push(ProjectConfig {
            name: "infra".into(),
            repositories: vec![
                serde_json::from_value::<RepositoryConfig>(
                    json!({"forge": "corp", "path": "ops/infra"}),
                )
                .unwrap(),
            ],
            context: Vec::new(),
            broker: false,
        });
        for forge in ["github", "corp"] {
            config.ui.oauth.insert(
                ForgeId(forge.into()),
                OAuthClient {
                    client_id: format!("{forge}-client"),
                    client_secret_file: secret.clone(),
                },
            );
        }
        configure(&mut config);
        let origins: BTreeSet<String> = origins.iter().map(|o| (*o).to_owned()).collect();
        let auth = Arc::new(
            ForgeAuth::new(
                Arc::new(accounts),
                &config,
                public_url,
                &origins,
                key.as_deref(),
            )
            .unwrap(),
        );
        let artifacts =
            artifact_store_local::LocalArtifactStore::new(dir.path().join("artifacts")).unwrap();
        let state = AppState::new(
            config,
            AuthMode::Forge,
            Gate::Forge(auth.site()),
            artifacts,
            tokio_util::sync::CancellationToken::new(),
        );
        let app = crate::app(
            state.clone(),
            Some(Arc::clone(&auth)),
            crate::cors(&origins),
        );
        Self {
            dir,
            app,
            auth,
            state,
        }
    }

    async fn send(&self, request: Request<Body>) -> Response<Body> {
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn get(&self, uri: &str, cookie: Option<&str>) -> Response<Body> {
        let mut request = Request::get(uri);
        if let Some(cookie) = cookie {
            request = request.header("cookie", cookie);
        }
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn log_out(&self, origin: &str) -> Response<Body> {
        let request = Request::delete("/api/v1/session")
            .header("origin", origin)
            .header("cookie", session_of(&[ada()]))
            .body(Body::empty())
            .unwrap();
        self.send(request).await
    }

    /// Starts a login, and answers the login cookie and the `state` the forge was sent.
    async fn start_login(&self) -> (String, String) {
        let response = self
            .get("/auth/github/login?returnTo=/projects/shop", None)
            .await;
        let location = header(&response, LOCATION);
        let state = query_param(&location, "state");
        let login = set_cookie(&response, SECURE_LOGIN_COOKIE).unwrap();
        (format!("{SECURE_LOGIN_COOKIE}={login}"), state)
    }

    async fn callback(&self, cookie: &str, state: &str) -> Response<Body> {
        self.get(
            &format!("/auth/github/callback?code={CODE}&state={state}"),
            Some(cookie),
        )
        .await
    }
}

fn header(response: &Response<Body>, name: axum::http::HeaderName) -> String {
    response.headers()[name].to_str().unwrap().to_owned()
}

fn set_cookies(response: &Response<Body>) -> Vec<String> {
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

/// The value the response sets the cookie `name` to.
fn set_cookie(response: &Response<Body>, name: &str) -> Option<String> {
    set_cookies(response).into_iter().find_map(|c| {
        c.strip_prefix(&format!("{name}="))
            .and_then(|rest| rest.split(';').next())
            .map(str::to_owned)
    })
}

fn query_param(url: &str, name: &str) -> String {
    Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
        .unwrap()
}

fn urlencode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

async fn json_of(response: Response<Body>) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

fn keys() -> Keys {
    Keys::derive(&MASTER_KEY).unwrap()
}

fn sealed_session(accounts: &[ForgeAccount], until: i64) -> String {
    sealed_session_named("s1", accounts, until)
}

fn sealed_session_named(id: &str, accounts: &[ForgeAccount], until: i64) -> String {
    let session = SessionCookie {
        id: id.into(),
        identities: accounts
            .iter()
            .map(|a| SessionIdentity {
                forge: a.forge.0.clone(),
                id: a.id,
                login: a.login.clone(),
                until,
            })
            .collect(),
    };
    format!(
        "{SECURE_SESSION_COOKIE}={}",
        cookie::seal(&keys().session, &session)
    )
}

/// A session cookie of `accounts`, valid for an hour.
fn session_of(accounts: &[ForgeAccount]) -> String {
    sealed_session(
        accounts,
        (Timestamp::now() + SignedDuration::from_hours(1)).as_second(),
    )
}

/// Ada's token, and her reading `acme/shop` only.
fn reading_shop(mut accounts: MockForge) -> MockForge {
    accounts
        .expect_identify()
        .withf(|_, token| token.expose() == TOKEN)
        .returning(|_, _| Box::pin(async { Ok(ada()) }));
    accounts
        .expect_readable()
        .returning(|_, _| Box::pin(async { Ok(vec![shop()]) }));
    accounts
}

fn reading() -> MockForge {
    reading_shop(MockForge::new())
}

/// The forge's side of a login whose code trades for [`TOKEN`]: its authorization page
/// carries the request's `state`.
fn forge_logging_in() -> MockForge {
    let mut accounts = MockForge::new();
    accounts.expect_authorization_url().returning(|_, request| {
        Ok(format!(
            "https://github.com/login/oauth/authorize?state={}",
            request.state
        ))
    });
    accounts
        .expect_redeem()
        .returning(|_, _| Box::pin(async { Ok(Secret::new(TOKEN)) }));
    reading_shop(accounts)
}

fn repository_ids(page: &Value) -> Vec<&str> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect()
}

struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

/// Every log line of this thread, at every level, until the guard drops.
fn capture_logs() -> (Arc<Mutex<Vec<u8>>>, tracing::subscriber::DefaultGuard) {
    let logs = Arc::new(Mutex::new(Vec::<u8>::new()));
    let writer = Arc::clone(&logs);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || CapturedLogs(Arc::clone(&writer)))
        .finish();
    (logs, tracing::subscriber::set_default(subscriber))
}

/// Forgets what was captured, once every call site the scenario reaches has registered.
///
/// A call site that a concurrent test registers, with no subscriber of its own, while this
/// thread installs its subscriber can keep tracing's cached answer that nobody listens: the
/// capture then misses its lines. Rebuilding the cache after a first pass over the scenario
/// makes every one of them ask again.
fn listen_afresh(logs: &Mutex<Vec<u8>>) {
    tracing_core::callsite::rebuild_interest_cache();
    logs.lock().unwrap().clear();
}

impl std::io::Write for CapturedLogs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn preflight(ui: &Ui, uri: &str, origin: &str) -> Response<Body> {
    let request = Request::options(uri)
        .header("origin", origin)
        .header("access-control-request-method", "GET")
        .body(Body::empty())
        .unwrap();
    ui.send(request).await
}

mod tokens;

#[test]
fn takes_a_path_of_the_ui_to_return_to() {
    let path = return_path(Some("/projects/shop?tab=runs#top"));

    assert_eq!(path.unwrap(), "/projects/shop?tab=runs#top");
}

#[tokio::test]
async fn refuses_to_return_anywhere_but_a_path_of_the_ui() {
    let ui = Ui::new(MockForge::new());
    let elsewhere = [
        "https://evil.example/",
        "//evil.example",
        "/\\evil.example",
        "evil.example",
        "@evil.example",
        "/a\r\nSet-Cookie:x",
        "/a b",
    ];

    for target in elsewhere {
        let uri = format!("/auth/github/login?returnTo={}", urlencode(target));

        let response = ui.get(&uri, None).await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{target}");
    }
}

#[tokio::test]
async fn starts_a_login_with_a_short_lived_cookie_scripts_cannot_read() {
    let ui = Ui::new(forge_logging_in());

    let response = ui
        .get("/auth/github/login?returnTo=/projects/shop", None)
        .await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(header(&response, LOCATION).starts_with("https://github.com/login/oauth/authorize"));
    let cookie = set_cookies(&response).pop().unwrap();
    assert!(cookie.starts_with("__Host-fournil_login="), "{cookie}");
    assert!(
        cookie.ends_with("; Path=/; Max-Age=600; HttpOnly; SameSite=Lax; Secure"),
        "{cookie}"
    );
}

#[tokio::test]
async fn names_the_login_cookie_without_the_host_prefix_over_plain_http() {
    let ui = Ui::at(forge_logging_in(), &[], "http://localhost:8080/fournil");

    let response = ui.get("/auth/github/login", None).await;

    let cookie = set_cookies(&response).pop().unwrap();
    assert!(cookie.starts_with("fournil_login="), "{cookie}");
    assert!(
        cookie.ends_with("; Path=/; Max-Age=600; HttpOnly; SameSite=Lax"),
        "{cookie}"
    );
}

#[tokio::test]
async fn answers_not_found_for_a_forge_without_an_oauth_client() {
    let ui = Ui::new(MockForge::new());

    let response = ui.get("/auth/elsewhere/login", None).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn logs_in_and_returns_to_the_page_asked_for() {
    let ui = Ui::new(forge_logging_in());
    let (login, state) = ui.start_login().await;

    let response = ui.callback(&login, &state).await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        header(&response, LOCATION),
        "https://ui.example/projects/shop"
    );
    let cookies = set_cookies(&response);
    assert!(
        cookies
            .iter()
            .any(|c| c.starts_with("__Host-fournil_session=")
                && c.ends_with("; Path=/; Max-Age=28800; HttpOnly; SameSite=Lax; Secure")),
        "{cookies:?}"
    );
    assert!(
        cookies
            .iter()
            .any(|c| c.starts_with("__Host-fournil_login=; Path=/; Max-Age=0")),
        "{cookies:?}"
    );
}

#[tokio::test]
async fn trades_the_code_with_the_verifier_of_the_challenge_sent() {
    let challenges: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut accounts = MockForge::new();
    let kept = Arc::clone(&challenges);
    accounts
        .expect_authorization_url()
        .returning(move |_, request| {
            kept.lock().unwrap().push(request.code_challenge.clone());
            Ok(format!(
                "https://github.com/login/oauth/authorize?state={}",
                request.state
            ))
        });
    let sent = Arc::clone(&challenges);
    accounts
        .expect_redeem()
        .withf(move |_, grant| {
            sent.lock().unwrap().first() == Some(&challenge(grant.code_verifier.expose()))
                && grant.code.expose() == CODE
                && grant.client_secret.expose() == CLIENT_SECRET
                && grant.redirect_uri == "https://ui.example/auth/github/callback"
        })
        .times(1)
        .returning(|_, _| Box::pin(async { Ok(Secret::new(TOKEN)) }));
    let ui = Ui::new(reading_shop(accounts));
    let (login, state) = ui.start_login().await;

    let response = ui.callback(&login, &state).await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn refuses_a_callback_whose_state_does_not_match() {
    let mut accounts = MockForge::new();
    accounts
        .expect_authorization_url()
        .returning(|_, r| Ok(format!("https://github.com/?state={}", r.state)));
    accounts.expect_redeem().never();
    let ui = Ui::new(accounts);
    let (login, _) = ui.start_login().await;

    let response = ui.callback(&login, "forged-state").await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(set_cookie(&response, SECURE_SESSION_COOKIE), None);
}

#[tokio::test]
async fn refuses_a_callback_in_a_browser_that_did_not_start_the_login() {
    let ui = Ui::new(forge_logging_in());
    let (_, state) = ui.start_login().await;

    let response = ui
        .get(
            &format!("/auth/github/callback?code={CODE}&state={state}"),
            None,
        )
        .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn refuses_an_expired_login_cookie() {
    let ui = Ui::new(MockForge::new());
    let login = LoginCookie {
        forge: "github".into(),
        state: "s".into(),
        verifier: "v".into(),
        return_to: "/".into(),
        until: (Timestamp::now() - SignedDuration::from_mins(1)).as_second(),
    };
    let cookie = format!(
        "{SECURE_LOGIN_COOKIE}={}",
        cookie::seal(&keys().login, &login)
    );

    let response = ui.callback(&cookie, "s").await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn keeps_the_token_out_of_the_logs_and_the_cookies() {
    let (logs, _guard) = capture_logs();
    let ui = Ui::new(forge_logging_in());
    let (login, state) = ui.start_login().await;
    ui.callback(&login, &state).await;
    listen_afresh(&logs);
    let (login, state) = ui.start_login().await;

    let response = ui.callback(&login, &state).await;

    let logs = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("logged in"), "{logs}");
    for (name, value) in [
        ("token", TOKEN),
        ("code", CODE),
        ("client secret", CLIENT_SECRET),
        ("state", &state),
    ] {
        assert!(!logs.contains(value), "the {name} was logged");
    }
    let session = set_cookie(&response, SECURE_SESSION_COOKIE).unwrap();
    let payload = URL_SAFE_NO_PAD
        .decode(session.split_once('.').unwrap().0)
        .unwrap();
    let payload = String::from_utf8(payload).unwrap();
    assert!(payload.contains("\"login\":\"ada\""), "{payload}");
    assert!(!format!("{:?}{payload}", set_cookies(&response)).contains(TOKEN));
}

#[tokio::test]
async fn reads_only_what_the_forge_lets_the_session_read() {
    let ui = Ui::new(reading());

    let response = ui
        .get("/api/v1/repositories", Some(&session_of(&[ada()])))
        .await;

    assert_eq!(
        repository_ids(&json_of(response).await),
        ["github:acme/shop"]
    );
}

#[tokio::test]
async fn answers_not_found_for_a_repository_the_forge_does_not_let_the_session_read() {
    let ui = Ui::new(reading());

    let response = ui
        .get(
            "/api/v1/repositories/github%3Aacme%2Fbilling",
            Some(&session_of(&[ada()])),
        )
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shows_nothing_of_a_forge_that_cannot_tell_what_the_account_reads() {
    let mut accounts = MockForge::new();
    accounts
        .expect_readable()
        .returning(|_, _| Box::pin(async { Err(PortError::RateLimited { retry_after: None }) }));
    let ui = Ui::new(accounts);

    let response = ui
        .get("/api/v1/repositories", Some(&session_of(&[ada()])))
        .await;

    assert_eq!(repository_ids(&json_of(response).await), Vec::<&str>::new());
}

#[tokio::test]
async fn asks_a_forge_that_failed_no_more_for_a_while_and_shows_nothing_of_it_meanwhile() {
    let mut accounts = MockForge::new();
    accounts
        .expect_readable()
        .times(1)
        .returning(|_, _| Box::pin(async { Err(PortError::RateLimited { retry_after: None }) }));
    let ui = Ui::new(accounts);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("cookie", session_of(&[ada()]).parse().unwrap());
    let first = Timestamp::now();
    ui.auth.caller(&headers, first).await;

    let caller = ui
        .auth
        .caller(&headers, first + SignedDuration::from_secs(20))
        .await;

    assert!(!caller.viewer.can_read(&shop()));
    assert_eq!(
        caller.viewer.expires(),
        Some(first + SignedDuration::from_secs(30))
    );
}

#[tokio::test]
async fn refuses_a_read_with_no_identity() {
    let ui = Ui::new(MockForge::new());

    let response = ui.get("/api/v1/repositories", None).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn refuses_a_tampered_session_cookie() {
    let ui = Ui::new(MockForge::new());
    let genuine = session_of(&[ada()]);
    let (body, tag) = genuine.split_once('.').unwrap();
    let tampered = format!("{body}A.{tag}");

    let response = ui.get("/api/v1/repositories", Some(&tampered)).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn refuses_a_session_cookie_signed_with_another_key() {
    let ui = Ui::new(MockForge::new());
    let session = SessionCookie {
        id: "s1".into(),
        identities: vec![SessionIdentity {
            forge: "github".into(),
            id: 42,
            login: "ada".into(),
            until: i64::MAX,
        }],
    };
    let foreign = Keys::derive(&[1; 32]).unwrap();
    let cookie = format!(
        "{SECURE_SESSION_COOKIE}={}",
        cookie::seal(&foreign.session, &session)
    );

    let response = ui.get("/api/v1/repositories", Some(&cookie)).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn refuses_an_expired_session_cookie() {
    let ui = Ui::new(MockForge::new());
    let expired = sealed_session(
        &[ada()],
        (Timestamp::now() - SignedDuration::from_secs(1)).as_second(),
    );

    let response = ui.get("/api/v1/repositories", Some(&expired)).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn leaves_out_a_project_held_only_on_a_forge_the_caller_has_not_logged_in_to() {
    let ui = Ui::new(reading());

    let response = ui
        .get("/api/v1/projects", Some(&session_of(&[ada()])))
        .await;

    let names: Vec<_> = json_of(response).await["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].clone())
        .collect();
    assert!(!names.contains(&json!("infra")), "{names:?}");
}

#[tokio::test]
async fn answers_not_found_for_a_project_held_only_on_a_forge_the_caller_has_not_logged_in_to() {
    let ui = Ui::new(reading());

    let response = ui
        .get("/api/v1/projects/infra", Some(&session_of(&[ada()])))
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn tells_who_the_caller_is_and_where_to_log_in() {
    let ui = Ui::new(reading());

    let response = ui.get("/api/v1/session", Some(&session_of(&[ada()]))).await;

    let session = json_of(response).await;
    assert_eq!(session["auth"], "forge");
    assert_eq!(
        session["identities"],
        json!([{"forgeId": "github", "accountId": "42", "login": "ada"}])
    );
    assert_eq!(
        session["forges"][0]["loginUrl"],
        "https://ui.example/auth/corp/login"
    );
}

#[tokio::test]
async fn logs_out_when_the_ui_asks() {
    let ui = Ui::new(reading());

    let response = ui.log_out(PUBLIC_URL).await;

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        set_cookie(&response, SECURE_SESSION_COOKIE).as_deref(),
        Some("")
    );
}

#[tokio::test]
async fn refuses_a_logout_a_page_of_another_site_asks_for() {
    let ui = Ui::new(reading());

    let response = ui.log_out("https://evil.example").await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(set_cookie(&response, SECURE_SESSION_COOKIE), None);
}

#[tokio::test]
async fn opens_the_api_to_an_allowed_origin_with_credentials() {
    let ui = Ui::allowing(MockForge::new(), &["https://dash.example"]);

    let response = preflight(&ui, "/api/v1/projects", "https://dash.example").await;

    let headers = response.headers();
    assert_eq!(
        headers["access-control-allow-origin"],
        "https://dash.example"
    );
    assert_eq!(headers["access-control-allow-credentials"], "true");
    assert!(
        headers
            .get_all("vary")
            .iter()
            .any(|v| v.to_str().unwrap().contains("origin")),
        "{headers:?}"
    );
}

#[tokio::test]
async fn keeps_the_api_closed_to_another_origin() {
    let ui = Ui::allowing(MockForge::new(), &["https://dash.example"]);

    let response = preflight(&ui, "/api/v1/projects", "https://evil.example").await;

    assert_eq!(response.headers().get("access-control-allow-origin"), None);
}

#[tokio::test]
async fn keeps_the_login_flow_out_of_cors() {
    let ui = Ui::allowing(MockForge::new(), &["https://dash.example"]);

    let response = preflight(&ui, "/auth/github/login", "https://dash.example").await;

    assert_eq!(response.headers().get("access-control-allow-origin"), None);
}

#[tokio::test]
async fn keeps_the_api_closed_to_every_origin_by_default() {
    let ui = Ui::new(MockForge::new());

    let response = preflight(&ui, "/api/v1/projects", PUBLIC_URL).await;

    assert_eq!(response.headers().get("access-control-allow-origin"), None);
}

/// Whether the body ends within `limit`, whatever it sent before.
async fn ends_within(response: Response<Body>, limit: std::time::Duration) -> bool {
    use tokio_stream::StreamExt as _;
    let mut body = response.into_body().into_data_stream();
    tokio::time::timeout(limit, async { while body.next().await.is_some() {} })
        .await
        .is_ok()
}

#[tokio::test]
async fn ends_the_update_stream_once_the_session_expires() {
    let ui = Ui::new(reading());
    let session = sealed_session(&[ada()], Timestamp::now().as_second() + 2);

    let response = ui.get("/api/v1/updates", Some(&session)).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(ends_within(response, std::time::Duration::from_secs(10)).await);
}

#[tokio::test]
async fn refuses_a_session_once_logged_out_of() {
    let ui = Ui::new(reading());
    ui.log_out(PUBLIC_URL).await;

    let response = ui
        .get("/api/v1/repositories", Some(&session_of(&[ada()])))
        .await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn keeps_another_session_of_the_same_person_after_a_logout() {
    let ui = Ui::new(reading());
    ui.log_out(PUBLIC_URL).await;
    let until = (Timestamp::now() + SignedDuration::from_hours(1)).as_second();
    let other = sealed_session_named("s2", &[ada()], until);

    let response = ui.get("/api/v1/repositories", Some(&other)).await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn gives_a_new_session_a_random_id() {
    let ui = Ui::new(forge_logging_in());
    let (login, state) = ui.start_login().await;

    let response = ui.callback(&login, &state).await;

    let session = set_cookie(&response, SECURE_SESSION_COOKIE).unwrap();
    let payload = URL_SAFE_NO_PAD
        .decode(session.split_once('.').unwrap().0)
        .unwrap();
    let payload: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(payload["id"].as_str().map(str::len), Some(43), "{payload}");
}

#[tokio::test]
async fn asks_again_when_the_access_it_was_shown_expires() {
    let ui = Ui::new(reading());
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("cookie", session_of(&[ada()]).parse().unwrap());
    let first = Timestamp::now();
    ui.auth.caller(&headers, first).await;

    let caller = ui
        .auth
        .caller(&headers, first + SignedDuration::from_mins(4))
        .await;

    assert_eq!(
        caller.viewer.expires(),
        Some(first + SignedDuration::from_mins(5))
    );
}

fn specs() -> RepoRef {
    RepoRef::new("github", "acme/specs")
}

fn libs() -> RepoRef {
    RepoRef::new("corp", "platform/libs")
}

fn grace() -> ForgeAccount {
    ForgeAccount {
        forge: ForgeId("corp".into()),
        id: 7,
        login: "grace".into(),
    }
}

fn repository_info(repo: RepoRef) -> RepositoryInfo {
    RepositoryInfo {
        repo,
        description: None,
        default_branch: "main".into(),
        default_head: domain::run::CommitId("abc123".into()),
        required_check: false,
    }
}

/// The forge, giving each repository the name it is asked by.
fn naming_as_asked(mut forge: MockForge) -> MockForge {
    forge
        .expect_repository()
        .returning(|repo| Box::pin(std::future::ready(Ok(repository_info(repo.clone())))));
    forge
}

/// A forge whose accounts read, of what they are asked, only `readable`; on `corp`, the
/// group `platform` holds `platform/libs`.
fn forge_reading(readable: &[RepoRef]) -> MockForge {
    naming_as_asked(forge_reading_named(readable))
}

/// A forge whose accounts read, of what they are asked, only `readable`, with no
/// repository named yet; on `corp`, the group `platform` holds `platform/libs`.
fn forge_reading_named(readable: &[RepoRef]) -> MockForge {
    let readable = readable.to_vec();
    let mut forge = MockForge::new();
    forge.expect_readable().returning(move |_, asked| {
        let answer = asked
            .iter()
            .filter(|r| readable.contains(r))
            .cloned()
            .collect();
        Box::pin(async move { Ok(answer) })
    });
    forge
        .expect_repositories()
        .withf(|forge, namespace| forge.0 == "corp" && namespace == "platform")
        .returning(|_, _| Box::pin(async { Ok(vec![repository_info(libs())]) }));
    forge
}

/// The UI, `shop` reading `context`, with a run `r1` on `acme/shop` whose agent read
/// `mirrors` and wrote a transcript.
async fn ui_with_a_run(forge: MockForge, context: Vec<RepoPattern>, mirrors: &[RepoRef]) -> Ui {
    ui_with_a_run_on("acme/shop", forge, context, mirrors).await
}

/// The same, the configuration naming the run's repository `shop`.
async fn ui_with_a_run_on(
    shop: &str,
    forge: MockForge,
    context: Vec<RepoPattern>,
    mirrors: &[RepoRef],
) -> Ui {
    let ui = Ui::reading_context(forge, &[], PUBLIC_URL, shop, context);
    ui.state.ingest(
        crate::index::Gained {
            restarted: false,
            events: vec![crate::testing::event(
                "e1",
                "run.started",
                "2026-12-13T10:00:00Z",
                &crate::testing::about(
                    shop,
                    1,
                    &json!({"runId": "r1", "role": "author", "model": "m", "base": "abc123", "resumedSession": null}),
                ),
            )],
        },
        Timestamp::now(),
    );
    let manifest = crate::testing::manifest("r1", Some("s-1"), mirrors);
    ui.state.artifacts().save_manifest(&manifest).await.unwrap();
    let transcript = ui
        .dir
        .path()
        .join("artifacts/runs/r1/engine/projects/-workspace");
    std::fs::create_dir_all(&transcript).unwrap();
    std::fs::write(
        transcript.join("s-1.jsonl"),
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done."}]}})
            .to_string()
            + "\n",
    )
    .unwrap();
    ui
}

fn exact(forge: &str, path: &str) -> RepoPattern {
    RepoPattern {
        forge: ForgeId(forge.into()),
        path: path.into(),
    }
}

#[tokio::test]
async fn hides_the_transcript_of_a_run_on_a_public_repository_that_read_a_private_context() {
    let ui = ui_with_a_run(
        forge_reading(&[shop()]),
        vec![exact("github", "acme/specs")],
        &[shop(), specs()],
    )
    .await;

    let response = ui
        .get("/api/v1/runs/r1/transcript", Some(&session_of(&[ada()])))
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shows_the_transcript_of_a_run_to_a_person_who_reads_its_context() {
    let ui = ui_with_a_run(
        forge_reading(&[shop(), specs()]),
        vec![exact("github", "acme/specs")],
        &[shop(), specs()],
    )
    .await;

    let response = ui
        .get("/api/v1/runs/r1/transcript", Some(&session_of(&[ada()])))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn hides_the_transcript_of_a_run_that_read_a_context_on_a_forge_the_person_is_not_logged_in_to()
 {
    let ui = ui_with_a_run(
        forge_reading(&[shop(), libs()]),
        vec![exact("corp", "platform/**")],
        &[shop(), libs()],
    )
    .await;

    let response = ui
        .get("/api/v1/runs/r1/transcript", Some(&session_of(&[ada()])))
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shows_the_transcript_of_a_run_that_read_two_forges_to_a_person_who_reads_both() {
    let ui = ui_with_a_run(
        forge_reading(&[shop(), libs()]),
        vec![exact("corp", "platform/**")],
        &[shop(), libs()],
    )
    .await;

    let response = ui
        .get(
            "/api/v1/runs/r1/transcript",
            Some(&session_of(&[ada(), grace()])),
        )
        .await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn shows_the_transcript_of_a_run_whose_manifest_names_a_repository_in_another_case() {
    let ui = ui_with_a_run_on(
        "Acme/Shop",
        forge_reading(&[RepoRef::new("github", "Acme/Shop")]),
        Vec::new(),
        &[shop()],
    )
    .await;

    let response = ui
        .get("/api/v1/runs/r1/transcript", Some(&session_of(&[ada()])))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn shows_the_transcript_of_a_run_on_a_repository_renamed_since_the_configuration_named_it() {
    let old = RepoRef::new("github", "acme/old-shop");
    let mut forge = forge_reading_named(&[old.clone(), shop()]);
    forge.expect_repository().returning(|repo| {
        let canonical = if repo.path == "acme/old-shop" {
            shop()
        } else {
            repo.clone()
        };
        Box::pin(std::future::ready(Ok(repository_info(canonical))))
    });
    let ui = ui_with_a_run_on("acme/old-shop", forge, Vec::new(), &[shop()]).await;

    let response = ui
        .get("/api/v1/runs/r1/transcript", Some(&session_of(&[ada()])))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
}
