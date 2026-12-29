use std::collections::BTreeMap;
use std::io::Write as _;

use argon2::Params;
use axum::body::Body;
use axum::http::{Method, Request};
use domain::config::{AllowedHosts, LoginProvider, LoginProviderKind, SuperAdmin};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::access::Gate;
use crate::api::workspace_tests::{invitation, workspace};
use crate::state::AppState;

const PUBLIC_URL: &str = "http://ui.example";
const ROOT: &str = "root@acme.example";
const ROOT_PASSWORD: &str = "correct horse battery staple";
const PASSWORD: &str = "a long enough password";

/// The cheapest parameters Argon2 takes, so that the tests run fast.
fn cheap() -> Params {
    Params::new(Params::MIN_M_COST, Params::MIN_T_COST, 1, None).unwrap()
}

/// A UI over a database of its own, its super admin written.
pub(crate) struct Instance {
    _dir: tempfile::TempDir,
    state: AppState,
    auth: Arc<Auth>,
    /// The database, with every right on it.
    pub(crate) pool: PgPool,
}

struct Setup {
    providers: Vec<LoginProvider>,
    allowlist: Vec<String>,
    hasher: Hasher,
    models: crate::models::Models,
    /// What a session key file holds; without it, the instance draws its own key.
    session_key: Option<[u8; 32]>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            providers: Vec::new(),
            allowlist: Vec::new(),
            hasher: Hasher::new(cheap()),
            models: crate::models::Models::none(),
            session_key: None,
        }
    }
}

async fn as_ui(pool: &PgPool) -> PgPool {
    store_postgres::testing::as_component(pool, domain::config::Component::Ui).await
}

/// The one host an OpenAI-compatible provider may point at in an [`Instance`].
pub(crate) const MODEL_HOST: &str = "llm.internal.example";
/// The one its webhooks may point at beside those of the chats.
pub(crate) const CHAT_HOST: &str = "chat.internal.example";

impl Instance {
    pub(crate) async fn new(pool: PgPool) -> Self {
        Self::with(pool, Setup::default()).await
    }

    /// A UI whose model providers run on `models`.
    pub(crate) async fn with_models(pool: PgPool, models: crate::models::Models) -> Self {
        Self::with(
            pool,
            Setup {
                models,
                ..Setup::default()
            },
        )
        .await
    }

    /// A UI that reaches `pool`'s database as the UI's role, as in production.
    async fn with(pool: PgPool, setup: Setup) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let password_file = dir.path().join("root.password");
        std::fs::write(&password_file, format!("{ROOT_PASSWORD}\n")).unwrap();
        let mut config = crate::testing::config(dir.path());
        config.auth = AuthConfig {
            super_admin: Some(SuperAdmin {
                email: ROOT.into(),
                password_file,
            }),
            login_providers: setup.providers,
            email_allowlist: setup.allowlist,
        };
        config.allowed_hosts = AllowedHosts(vec![MODEL_HOST.to_owned()]);
        config.webhook_hosts = AllowedHosts(vec![CHAT_HOST.to_owned()]);
        let session_key_file = setup.session_key.map(|key| {
            let path = dir.path().join("session.key");
            std::fs::write(&path, key).unwrap();
            path
        });
        let settings = Settings {
            public_url: PUBLIC_URL,
            allowed_origins: &BTreeSet::new(),
            session_key_file: session_key_file.as_deref(),
            client_ip_header: Some(HeaderName::from_static("x-forwarded-for")),
            https_only: false,
        };
        let auth = Arc::new(
            Auth::new(
                &settings,
                &config.auth,
                Accounts::new(as_ui(&pool).await),
                setup.hasher,
            )
            .unwrap(),
        );
        auth.upsert_super_admin().await.unwrap();
        let artifacts = Accounts::new(as_ui(&pool).await).artifacts();
        let state = AppState::new(
            config,
            Gate::Accounts(Arc::clone(&auth)),
            artifacts,
            setup.models,
            tokio_util::sync::CancellationToken::new(),
        );
        Self {
            _dir: dir,
            state,
            auth,
            pool,
        }
    }

    /// Two replicas of one UI: the same database and the same session key, on `models`.
    pub(crate) async fn replicas(pool: PgPool, models: [crate::models::Models; 2]) -> (Self, Self) {
        let [one, other] = models.map(|models| Setup {
            models,
            session_key: Some([7; 32]),
            ..Setup::default()
        });
        (
            Self::with(pool.clone(), one).await,
            Self::with(pool, other).await,
        )
    }

    pub(crate) fn state(&self) -> &AppState {
        &self.state
    }

    pub(crate) async fn root(&self) -> Browser {
        self.signed_in(ROOT, ROOT_PASSWORD).await
    }

    async fn signed_in(&self, email: &str, password: &str) -> Browser {
        let mut browser = Browser::default();
        let answer = browser.log_in(self, email, password).await;
        assert_eq!(answer.status, StatusCode::NO_CONTENT, "{:?}", answer.body);
        browser
    }

    /// A link's secret, from an admin's browser.
    async fn link(&self, admin: &mut Browser, uri: &str) -> String {
        let answer = admin.send(self, Method::POST, uri, None).await;
        assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
        let url = answer.body["url"].as_str().unwrap();
        url.split_once('#').unwrap().1.to_owned()
    }

    async fn invitation(&self) -> String {
        self.link(&mut self.root().await, "/api/v1/invitations")
            .await
    }

    /// An account made from an invitation, and the browser it signed in.
    pub(crate) async fn account(&self, email: &str) -> (Uuid, Browser) {
        let invitation = self.invitation().await;
        let mut browser = Browser::default();
        let answer = browser
            .send(
                self,
                Method::POST,
                "/api/v1/users",
                Some(json!({"invitation": invitation, "email": email, "password": PASSWORD})),
            )
            .await;
        assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
        let id = answer.body["id"].as_str().unwrap().parse().unwrap();
        (id, browser)
    }

    /// A token of the browser's account for its first workspace, made for it when it has none.
    pub(crate) async fn token(&self, browser: &mut Browser) -> String {
        let mut workspaces = browser
            .send(self, Method::GET, "/api/v1/workspaces", None)
            .await
            .body;
        if workspaces.as_array().is_none_or(Vec::is_empty) {
            let slug = format!("w{}", Uuid::now_v7().simple());
            let created = browser
                .send(
                    self,
                    Method::POST,
                    "/api/v1/workspaces",
                    Some(json!({"slug": slug, "name": "Tokens"})),
                )
                .await;
            workspaces = json!([created.body]);
        }
        self.token_for(browser, &workspaces[0]["id"]).await
    }

    pub(crate) async fn token_for(&self, browser: &mut Browser, workspace: &Value) -> String {
        let answer = browser
            .send(
                self,
                Method::POST,
                "/api/v1/tokens",
                Some(json!({"name": "ci", "expiresInDays": 30, "workspaceId": workspace})),
            )
            .await;
        assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
        answer.body["token"].as_str().unwrap().to_owned()
    }
}

#[derive(Debug)]
pub(crate) struct Answer {
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Value,
}

/// A browser on a page of the UI: it keeps its cookies, and sends the UI's `Origin` with
/// whatever changes something.
#[derive(Debug, Clone)]
pub(crate) struct Browser {
    cookies: BTreeMap<String, String>,
    origin: Option<&'static str>,
    bearer: Option<String>,
    ip: &'static str,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            cookies: BTreeMap::new(),
            origin: Some(PUBLIC_URL),
            bearer: None,
            ip: "203.0.113.7",
        }
    }
}

impl Browser {
    /// The browser on a page of another site.
    pub(crate) fn lured(self) -> Self {
        Self {
            origin: Some("https://evil.example"),
            ..self
        }
    }

    pub(crate) fn script(token: &str) -> Self {
        Self {
            origin: None,
            bearer: Some(token.to_owned()),
            ..Self::default()
        }
    }

    pub(crate) async fn send(
        &mut self,
        ui: &Instance,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Answer {
        let body = body.map(|body| ("application/json", body.to_string()));
        self.send_body(ui, method, uri, body).await
    }

    /// Submits a form of the UI, as a browser does: `form` is URL-encoded.
    pub(crate) async fn submit(&mut self, ui: &Instance, uri: &str, form: &str) -> Answer {
        let body = Some(("application/x-www-form-urlencoded", form.to_owned()));
        self.send_body(ui, Method::POST, uri, body).await
    }

    /// Opens `uri` and hands back its body as it streams, for the update stream.
    pub(crate) async fn stream(
        &self,
        ui: &Instance,
        uri: &str,
    ) -> (StatusCode, axum::body::BodyDataStream) {
        let response = crate::app(ui.state.clone(), None)
            .oneshot(self.request(&Method::GET, uri, None))
            .await
            .unwrap();
        (response.status(), response.into_body().into_data_stream())
    }

    async fn send_body(
        &mut self,
        ui: &Instance,
        method: Method,
        uri: &str,
        body: Option<(&str, String)>,
    ) -> Answer {
        let response = crate::app(ui.state.clone(), None)
            .oneshot(self.request(&method, uri, body))
            .await
            .unwrap();
        for set in response.headers().get_all("set-cookie") {
            let set = set.to_str().unwrap();
            let (pair, attributes) = set.split_once(';').unwrap_or((set, ""));
            let (name, value) = pair.split_once('=').unwrap();
            if attributes.contains("Max-Age=0") {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_owned(), value.to_owned());
            }
        }
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        Answer {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    fn request(&self, method: &Method, uri: &str, body: Option<(&str, String)>) -> Request<Body> {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "ui.example")
            .header("x-forwarded-for", self.ip);
        if let Some(origin) = self.origin {
            let site = if origin == PUBLIC_URL {
                "same-origin"
            } else {
                "cross-site"
            };
            request = request.header("sec-fetch-site", site);
            if *method != Method::GET {
                request = request.header("origin", origin);
            }
        }
        if !self.cookies.is_empty() {
            let cookies: Vec<_> = self
                .cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            request = request.header("cookie", cookies.join("; "));
        }
        if let Some(token) = &self.bearer {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        match body {
            Some((kind, body)) => request.header("content-type", kind).body(Body::from(body)),
            None => request.body(Body::empty()),
        }
        .unwrap()
    }

    async fn log_in(&mut self, ui: &Instance, email: &str, password: &str) -> Answer {
        self.send(
            ui,
            Method::POST,
            "/api/v1/session",
            Some(json!({"email": email, "password": password})),
        )
        .await
    }

    /// Whether the browser reads what its account may.
    async fn reads(&mut self, ui: &Instance) -> StatusCode {
        self.send(ui, Method::GET, "/api/v1/workspaces", None)
            .await
            .status
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn signs_in_with_the_super_admins_password_from_its_file(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = Browser::default();

    let answer = browser.log_in(&ui, ROOT, ROOT_PASSWORD).await;

    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(browser.reads(&ui).await, StatusCode::OK);
    let session = browser
        .send(&ui, Method::GET, "/api/v1/session", None)
        .await;
    assert_eq!(session.body["user"]["instanceRole"], "super_admin");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_nothing_without_signing_in(pool: PgPool) {
    let ui = Instance::new(pool).await;

    let status = Browser::default().reads(&ui).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_wrong_password_as_it_refuses_an_unknown_email(pool: PgPool) {
    let ui = Instance::new(pool).await;

    let wrong = Browser::default()
        .log_in(&ui, ROOT, "not the password")
        .await;
    let unknown = Browser::default()
        .log_in(&ui, "nobody@acme.example", ROOT_PASSWORD)
        .await;

    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.body, unknown.body);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_login_from_another_site(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = Browser {
        origin: Some("https://evil.example"),
        ..Browser::default()
    };

    let answer = browser.log_in(&ui, ROOT, ROOT_PASSWORD).await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    assert_eq!(answer.body["type"], "cross-site");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_even_the_right_password_after_five_failures_for_one_account_from_there(
    pool: PgPool,
) {
    let ui = Instance::new(pool).await;
    for _ in 0..5 {
        Browser::default()
            .log_in(&ui, ROOT, "not the password")
            .await;
    }

    let answer = Browser::default().log_in(&ui, ROOT, ROOT_PASSWORD).await;

    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = answer.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=900).contains(&retry), "{retry}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_the_account_in_from_another_address_after_failures_from_one(pool: PgPool) {
    let ui = Instance::new(pool).await;
    for _ in 0..5 {
        Browser::default()
            .log_in(&ui, ROOT, "not the password")
            .await;
    }

    let answer = Browser {
        ip: "198.51.100.1",
        ..Browser::default()
    }
    .log_in(&ui, ROOT, ROOT_PASSWORD)
    .await;

    assert_eq!(answer.status, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn checks_no_more_passwords_than_the_limit_when_logins_arrive_at_once(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browsers: [Browser; 8] = Default::default();
    let [a, b, c, d, e, f, g, h] = &mut browsers;
    let wrong = "not the password";

    let answers = tokio::join!(
        a.log_in(&ui, ROOT, wrong),
        b.log_in(&ui, ROOT, wrong),
        c.log_in(&ui, ROOT, wrong),
        d.log_in(&ui, ROOT, wrong),
        e.log_in(&ui, ROOT, wrong),
        f.log_in(&ui, ROOT, wrong),
        g.log_in(&ui, ROOT, wrong),
        h.log_in(&ui, ROOT, wrong),
    );

    let statuses = [
        answers.0.status,
        answers.1.status,
        answers.2.status,
        answers.3.status,
        answers.4.status,
        answers.5.status,
        answers.6.status,
        answers.7.status,
    ];
    let checked = statuses
        .iter()
        .filter(|s| **s == StatusCode::UNAUTHORIZED)
        .count();
    assert_eq!(checked, 5, "{statuses:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_logins_from_an_address_after_twenty_failures_there(pool: PgPool) {
    let ui = Instance::new(pool).await;
    for n in 0..20 {
        Browser::default()
            .log_in(&ui, &format!("guess{n}@acme.example"), "not the password")
            .await;
    }

    let blocked = Browser::default().log_in(&ui, ROOT, ROOT_PASSWORD).await;
    let elsewhere = Browser {
        ip: "198.51.100.1",
        ..Browser::default()
    }
    .log_in(&ui, ROOT, ROOT_PASSWORD)
    .await;

    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(elsewhere.status, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn rehashes_a_password_made_with_other_parameters_on_login(pool: PgPool) {
    let ui = Instance::new(pool.clone()).await;
    let (id, _) = ui.account("ada@acme.example").await;
    let stronger = Params::new(Params::MIN_M_COST * 2, 1, 1, None).unwrap();
    let later = Instance::with(
        pool,
        Setup {
            hasher: Hasher::new(stronger),
            ..Setup::default()
        },
    )
    .await;

    later.signed_in("ada@acme.example", PASSWORD).await;

    let stored = later.auth.accounts().user(id).await.unwrap().unwrap();
    let hash = stored.password_hash.unwrap();
    assert!(
        hash.contains(&format!("m={}", Params::MIN_M_COST * 2)),
        "{hash}"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn drops_every_session_of_an_account_whose_password_is_reset(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (id, mut first) = ui.account("ada@acme.example").await;
    let mut second = ui.signed_in("ada@acme.example", PASSWORD).await;
    let reset = ui
        .link(
            &mut ui.root().await,
            &format!("/api/v1/users/{id}/password-resets"),
        )
        .await;
    let mut resetting = Browser::default();

    let answer = resetting
        .send(
            &ui,
            Method::POST,
            "/api/v1/password-changes",
            Some(json!({"resetToken": reset, "password": "another long password"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{:?}", answer.body);
    assert_eq!(first.reads(&ui).await, StatusCode::UNAUTHORIZED);
    assert_eq!(second.reads(&ui).await, StatusCode::UNAUTHORIZED);
    assert_eq!(resetting.reads(&ui).await, StatusCode::OK);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn drops_every_other_session_of_an_account_that_changes_its_password(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut changing) = ui.account("ada@acme.example").await;
    let mut other = ui.signed_in("ada@acme.example", PASSWORD).await;

    let answer = changing
        .send(
            &ui,
            Method::POST,
            "/api/v1/password-changes",
            Some(json!({"currentPassword": PASSWORD, "password": "another long password"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{:?}", answer.body);
    assert_eq!(other.reads(&ui).await, StatusCode::UNAUTHORIZED);
    assert_eq!(changing.reads(&ui).await, StatusCode::OK);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn drops_every_session_and_token_of_a_deactivated_account(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (id, mut browser) = ui.account("ada@acme.example").await;
    let mut script = Browser::script(&ui.token(&mut browser).await);

    let answer = ui
        .root()
        .await
        .send(
            &ui,
            Method::PATCH,
            &format!("/api/v1/users/{id}"),
            Some(json!({"active": false})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    assert_eq!(browser.reads(&ui).await, StatusCode::UNAUTHORIZED);
    assert_eq!(script.reads(&ui).await, StatusCode::UNAUTHORIZED);
    let again = Browser::default()
        .log_in(&ui, "ada@acme.example", PASSWORD)
        .await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_api_tokens_working_after_a_password_change(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut browser) = ui.account("ada@acme.example").await;
    let mut script = Browser::script(&ui.token(&mut browser).await);

    browser
        .send(
            &ui,
            Method::POST,
            "/api/v1/password-changes",
            Some(json!({"currentPassword": PASSWORD, "password": "another long password"})),
        )
        .await;

    assert_eq!(script.reads(&ui).await, StatusCode::OK);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_session_logged_out_of_wherever_its_cookie_is_replayed(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = ui.root().await;
    let mut copy = browser.clone();

    let answer = browser
        .send(&ui, Method::DELETE, "/api/v1/session", None)
        .await;

    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(copy.reads(&ui).await, StatusCode::UNAUTHORIZED);
}

async fn replicas(pool: PgPool) -> (Instance, Instance) {
    let models = [(); 2].map(|()| crate::models::Models::none());
    Instance::replicas(pool, models).await
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn counts_failed_logins_across_replicas(pool: PgPool) {
    let (one, other) = replicas(pool).await;
    let wrong = cookie::random_token(32);
    for ui in [&one, &other, &one, &other, &one] {
        let answer = Browser::default().log_in(ui, ROOT, &wrong).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    }

    let answers = [
        Browser::default().log_in(&one, ROOT, ROOT_PASSWORD).await,
        Browser::default().log_in(&other, ROOT, ROOT_PASSWORD).await,
    ];

    let statuses = answers.map(|answer| answer.status);
    assert_eq!(statuses, [StatusCode::TOO_MANY_REQUESTS; 2]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_on_a_replica_with_a_session_started_on_another(pool: PgPool) {
    let (one, other) = replicas(pool).await;
    let mut browser = one.root().await;

    let status = browser.reads(&other).await;

    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_on_every_replica_a_session_logged_out_of_on_one(pool: PgPool) {
    let (one, other) = replicas(pool).await;
    let mut browser = one.root().await;
    let mut copy = browser.clone();

    browser
        .send(&one, Method::DELETE, "/api/v1/session", None)
        .await;

    assert_eq!(copy.reads(&other).await, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn looks_up_only_the_first_sessions_of_a_request(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let root = ui.auth.accounts.user_by_email(ROOT).await.unwrap().unwrap();
    let cookie_of = |user: Uuid| {
        let session = SessionCookie {
            id: cookie::random_token(32),
            user,
            epoch: root.session_epoch,
            until: Timestamp::now().as_second() + 60,
        };
        let value = cookie::seal(&ui.auth.keys.session, &session);
        format!("{SESSION_COOKIE}={value}")
    };
    let after = |dead: usize| {
        let mut cookies: Vec<_> = (0..dead).map(|_| cookie_of(Uuid::now_v7())).collect();
        cookies.push(cookie_of(root.id));
        HeaderMap::from_iter([(
            axum::http::header::COOKIE,
            cookies.join("; ").parse().unwrap(),
        )])
    };
    let now = Timestamp::now();

    let read = [
        ui.auth.caller(&after(SESSIONS_READ - 1), now).await,
        ui.auth.caller(&after(SESSIONS_READ), now).await,
    ];

    assert_eq!(read.map(|caller| caller.unwrap().is_some()), [true, false]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_with_an_api_token_its_owner_created(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut browser) = ui.account("ada@acme.example").await;

    let token = ui.token(&mut browser).await;

    let encoded = token.strip_prefix("fournil_").unwrap();
    assert_eq!(encoded.len(), 43);
    assert_eq!(Browser::script(&token).reads(&ui).await, StatusCode::OK);
    let listed = browser.send(&ui, Method::GET, "/api/v1/tokens", None).await;
    assert_eq!(listed.body["total"], 1);
    assert_eq!(listed.body["items"][0]["name"], "ci");
    assert!(!listed.body.to_string().contains(encoded));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_create_a_token_with_a_token(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut browser) = ui.account("ada@acme.example").await;
    let mut script = Browser::script(&ui.token(&mut browser).await);

    let answer = script
        .send(
            &ui,
            Method::POST,
            "/api/v1/tokens",
            Some(json!({"name": "more", "expiresInDays": 90})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    assert_eq!(answer.body["type"], "session-required");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_create_a_token_for_a_page_of_another_site(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = ui.root().await;
    browser.origin = Some("https://evil.example");

    let answer = browser
        .send(
            &ui,
            Method::POST,
            "/api/v1/tokens",
            Some(json!({"name": "stolen", "expiresInDays": 90})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    assert_eq!(answer.body["type"], "cross-site");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_token_lifetime_outside_one_to_ninety_days(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = ui.root().await;

    let mut statuses = Vec::new();
    for days in [0, 91] {
        let answer = browser
            .send(
                &ui,
                Method::POST,
                "/api/v1/tokens",
                Some(json!({"name": "ci", "expiresInDays": days})),
            )
            .await;
        statuses.push(answer.status);
    }

    assert_eq!(statuses, [StatusCode::UNPROCESSABLE_ENTITY; 2]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_revoked_token(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = ui.root().await;
    let token = ui.token(&mut browser).await;
    let listed = browser.send(&ui, Method::GET, "/api/v1/tokens", None).await;
    let id = listed.body["items"][0]["id"].as_str().unwrap().to_owned();

    let answer = browser
        .send(&ui, Method::DELETE, &format!("/api/v1/tokens/{id}"), None)
        .await;

    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(
        Browser::script(&token).reads(&ui).await,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn uses_an_invitation_once(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let invitation = ui.invitation().await;
    let create =
        |email: &str| json!({"invitation": invitation, "email": email, "password": PASSWORD});
    let first = Browser::default()
        .send(
            &ui,
            Method::POST,
            "/api/v1/users",
            Some(create("ada@acme.example")),
        )
        .await;

    let second = Browser::default()
        .send(
            &ui,
            Method::POST,
            "/api/v1/users",
            Some(create("bob@acme.example")),
        )
        .await;

    assert_eq!(first.status, StatusCode::CREATED);
    assert_eq!(second.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(second.body["type"], "invalid-link");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_password_shorter_than_twelve_characters(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let invitation = ui.invitation().await;

    let answer = Browser::default()
        .send(
            &ui,
            Method::POST,
            "/api/v1/users",
            Some(json!({"invitation": invitation, "email": "ada@acme.example", "password": "elevenchars"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_an_invitation_usable_after_an_email_already_taken(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let invitation = ui.invitation().await;
    let create =
        |email: &str| json!({"invitation": invitation, "email": email, "password": PASSWORD});

    let taken = Browser::default()
        .send(
            &ui,
            Method::POST,
            "/api/v1/users",
            Some(create("ROOT@acme.example")),
        )
        .await;
    let free = Browser::default()
        .send(
            &ui,
            Method::POST,
            "/api/v1/users",
            Some(create("ada@acme.example")),
        )
        .await;

    assert_eq!(taken.status, StatusCode::CONFLICT);
    assert_eq!(free.status, StatusCode::CREATED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_the_accounts_to_instance_admins_only(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut browser) = ui.account("ada@acme.example").await;

    let refused = browser.send(&ui, Method::GET, "/api/v1/users", None).await;
    let listed = ui
        .root()
        .await
        .send(&ui, Method::GET, "/api/v1/users", None)
        .await;

    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(listed.body["total"], 2);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_only_the_super_admin_change_who_is_an_admin(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (ada, _) = ui.account("ada@acme.example").await;
    let (bob, _) = ui.account("bob@acme.example").await;
    let mut root = ui.root().await;
    root.send(
        &ui,
        Method::PATCH,
        &format!("/api/v1/users/{ada}"),
        Some(json!({"admin": true})),
    )
    .await;
    let mut admin = ui.signed_in("ada@acme.example", PASSWORD).await;

    let answer = admin
        .send(
            &ui,
            Method::PATCH,
            &format!("/api/v1/users/{bob}"),
            Some(json!({"admin": true})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    let invited = admin
        .send(&ui, Method::POST, "/api/v1/invitations", None)
        .await;
    assert_eq!(invited.status, StatusCode::CREATED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_the_super_admin_to_the_configuration(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let root_id = ui
        .auth
        .accounts()
        .user_by_email(ROOT)
        .await
        .unwrap()
        .unwrap()
        .id;
    let (ada, _) = ui.account("ada@acme.example").await;
    ui.root()
        .await
        .send(
            &ui,
            Method::PATCH,
            &format!("/api/v1/users/{ada}"),
            Some(json!({"admin": true})),
        )
        .await;
    let mut admin = ui.signed_in("ada@acme.example", PASSWORD).await;

    let deactivated = admin
        .send(
            &ui,
            Method::PATCH,
            &format!("/api/v1/users/{root_id}"),
            Some(json!({"active": false})),
        )
        .await;
    let reset = admin
        .send(
            &ui,
            Method::POST,
            &format!("/api/v1/users/{root_id}/password-resets"),
            None,
        )
        .await;

    assert_eq!(deactivated.status, StatusCode::FORBIDDEN);
    assert_eq!(reset.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn drops_the_super_admins_sessions_when_its_password_file_changes(pool: PgPool) {
    let ui = Instance::new(pool.clone()).await;
    let mut browser = ui.root().await;
    let dir = tempfile::tempdir().unwrap();
    let password_file = dir.path().join("root.password");
    std::fs::write(&password_file, "a brand new root password").unwrap();
    let config = AuthConfig {
        super_admin: Some(SuperAdmin {
            email: ROOT.into(),
            password_file,
        }),
        ..AuthConfig::default()
    };
    let restarted = Auth::new(
        &Settings {
            public_url: PUBLIC_URL,
            allowed_origins: &BTreeSet::new(),
            session_key_file: None,
            client_ip_header: None,
            https_only: false,
        },
        &config,
        Accounts::new(pool),
        Hasher::new(cheap()),
    )
    .unwrap();

    restarted.upsert_super_admin().await.unwrap();

    assert_eq!(browser.reads(&ui).await, StatusCode::UNAUTHORIZED);
    ui.signed_in(ROOT, "a brand new root password").await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_super_admins_sessions_when_its_password_file_is_unchanged(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut browser = ui.root().await;

    ui.auth.upsert_super_admin().await.unwrap();

    assert_eq!(browser.reads(&ui).await, StatusCode::OK);
}

/// An `OpenID` provider whose people sign in with the code `code`. Like a real one, it trades
/// a code only for the verifier of the challenge its authorization page was given.
struct Provider {
    server: MockServer,
    secret: tempfile::NamedTempFile,
    challenge: Arc<std::sync::Mutex<Option<String>>>,
}

impl Provider {
    async fn start() -> Self {
        let server = MockServer::start().await;
        let base = server.uri();
        Mock::given(method("GET"))
            .and(path("/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "userinfo_endpoint": format!("{base}/userinfo"),
            })))
            .mount(&server)
            .await;
        let mut secret = tempfile::NamedTempFile::new().unwrap();
        writeln!(secret, "s3cr3t").unwrap();
        Self {
            server,
            secret,
            challenge: Arc::default(),
        }
    }

    /// What the browser's trip to the authorization page tells the provider.
    fn authorize(&self, authorize: &Url) {
        let challenge = authorize
            .query_pairs()
            .find_map(|(k, v)| (k == "code_challenge").then(|| v.into_owned()));
        *self.challenge.lock().unwrap() = challenge;
    }

    fn config(&self) -> LoginProvider {
        LoginProvider {
            id: "sso".into(),
            kind: LoginProviderKind::Oidc,
            name: None,
            issuer: Some(self.server.uri()),
            url: None,
            api_url: None,
            client_id: "fournil".into(),
            client_secret_file: self.secret.path().to_owned(),
        }
    }

    /// Whoever signs in with `code` is the provider's `subject`, with `email` verified.
    async fn person(&self, code: &str, subject: &str, email: &str) {
        let challenge = Arc::clone(&self.challenge);
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains(format!("code={code}")))
            .and(move |request: &wiremock::Request| {
                let verifier = url::form_urlencoded::parse(&request.body)
                    .find_map(|(k, v)| (k == "code_verifier").then(|| v.into_owned()));
                let expected = challenge.lock().unwrap().clone();
                verifier.is_some_and(|v| Some(super::challenge(&v)) == expected)
            })
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"access_token": format!("at-{code}")})),
            )
            .mount(&self.server)
            .await;
        Mock::given(method("GET"))
            .and(path("/userinfo"))
            .and(header(
                "authorization",
                format!("Bearer at-{code}").as_str(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "sub": subject, "email": email, "email_verified": true,
                "preferred_username": subject,
            })))
            .mount(&self.server)
            .await;
    }
}

async fn provider_instance(pool: PgPool, provider: &Provider) -> Instance {
    Instance::with(
        pool,
        Setup {
            providers: vec![provider.config()],
            allowlist: vec!["@acme.example".into()],
            ..Setup::default()
        },
    )
    .await
}

/// Goes through the provider's login with `code`, linking when `link`: the page fournil sends
/// the browser to in the end.
async fn through_provider(
    provider: &Provider,
    ui: &Instance,
    browser: &mut Browser,
    code: &str,
    link: bool,
) -> String {
    let form = if link {
        "link=true&returnTo=/account"
    } else {
        ""
    };
    through_provider_with(provider, ui, browser, code, form).await
}

/// [`through_provider`], the login started with `form`.
async fn through_provider_with(
    provider: &Provider,
    ui: &Instance,
    browser: &mut Browser,
    code: &str,
    form: &str,
) -> String {
    let started = browser.submit(ui, "/auth/sso/login", form).await;
    assert_eq!(started.status, StatusCode::SEE_OTHER, "{:?}", started.body);
    let authorize = Url::parse(started.headers["location"].to_str().unwrap()).unwrap();
    provider.authorize(&authorize);
    let state = authorize
        .query_pairs()
        .find_map(|(k, v)| (k == "state").then(|| v.into_owned()))
        .unwrap_or_default();
    let back = browser
        .send(
            ui,
            Method::GET,
            &format!("/auth/sso/callback?code={code}&state={state}"),
            None,
        )
        .await;
    assert_eq!(back.status, StatusCode::SEE_OTHER);
    back.headers["location"].to_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn signs_up_through_a_provider_with_an_allowed_verified_email(pool: PgPool) {
    let provider = Provider::start().await;
    provider.person("c1", "u-1", "ada@acme.example").await;
    let ui = provider_instance(pool, &provider).await;
    let mut browser = Browser::default();

    let landed = through_provider(&provider, &ui, &mut browser, "c1", false).await;

    assert_eq!(landed, format!("{PUBLIC_URL}/"));
    assert_eq!(browser.reads(&ui).await, StatusCode::OK);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_sign_up_through_a_provider_whose_email_is_not_allowed(pool: PgPool) {
    let provider = Provider::start().await;
    provider.person("c1", "u-1", "eve@elsewhere.example").await;
    let ui = provider_instance(pool, &provider).await;
    let mut browser = Browser::default();

    let landed = through_provider(&provider, &ui, &mut browser, "c1", false).await;

    assert_eq!(landed, format!("{PUBLIC_URL}/login?error=not-allowed"));
    assert_eq!(browser.reads(&ui).await, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_sign_up_through_a_provider_whose_email_has_an_account(pool: PgPool) {
    let provider = Provider::start().await;
    provider.person("c1", "u-1", ROOT).await;
    let ui = provider_instance(pool, &provider).await;

    let landed = through_provider(&provider, &ui, &mut Browser::default(), "c1", false).await;

    assert_eq!(landed, format!("{PUBLIC_URL}/login?error=email-taken"));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn signs_in_with_a_provider_account_once_linked(pool: PgPool) {
    let provider = Provider::start().await;
    provider
        .person("c1", "root-on-sso", "someone@else.example")
        .await;
    let ui = provider_instance(pool, &provider).await;
    let mut root = ui.root().await;

    let linked = through_provider(&provider, &ui, &mut root, "c1", true).await;
    let mut later = Browser::default();
    let landed = through_provider(&provider, &ui, &mut later, "c1", false).await;

    assert_eq!(linked, format!("{PUBLIC_URL}/account"));
    assert_eq!(landed, format!("{PUBLIC_URL}/"));
    let session = later.send(&ui, Method::GET, "/api/v1/session", None).await;
    assert_eq!(session.body["user"]["email"], ROOT);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_link_a_provider_account_linked_to_another_account(pool: PgPool) {
    let provider = Provider::start().await;
    provider.person("c1", "u-1", "ada@acme.example").await;
    let ui = provider_instance(pool, &provider).await;
    through_provider(&provider, &ui, &mut Browser::default(), "c1", false).await;
    let mut root = ui.root().await;

    let landed = through_provider(&provider, &ui, &mut root, "c1", true).await;

    assert_eq!(landed, format!("{PUBLIC_URL}/account?error=identity-taken"));
    let session = root.send(&ui, Method::GET, "/api/v1/session", None).await;
    assert_eq!(session.body["user"]["identities"], json!([]));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_start_a_link_without_a_session(pool: PgPool) {
    let provider = Provider::start().await;
    let ui = provider_instance(pool, &provider).await;

    let started = Browser::default()
        .submit(&ui, "/auth/sso/login", "link=true")
        .await;

    assert_eq!(
        started.headers["location"],
        format!("{PUBLIC_URL}/account?error=session-required").as_str()
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_callback_whose_state_does_not_match(pool: PgPool) {
    let provider = Provider::start().await;
    provider.person("c1", "u-1", "ada@acme.example").await;
    let ui = provider_instance(pool, &provider).await;
    let mut browser = Browser::default();
    browser.submit(&ui, "/auth/sso/login", "").await;

    let back = browser
        .send(
            &ui,
            Method::GET,
            "/auth/sso/callback?code=c1&state=forged",
            None,
        )
        .await;

    assert_eq!(
        back.headers["location"],
        format!("{PUBLIC_URL}/login?error=start-again").as_str()
    );
    assert_eq!(browser.reads(&ui).await, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_unlink_the_last_way_an_account_signs_in(pool: PgPool) {
    let provider = Provider::start().await;
    provider.person("c1", "u-1", "ada@acme.example").await;
    let ui = provider_instance(pool, &provider).await;
    let mut browser = Browser::default();
    through_provider(&provider, &ui, &mut browser, "c1", false).await;
    let session = browser
        .send(&ui, Method::GET, "/api/v1/session", None)
        .await;
    let identity = session.body["user"]["identities"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let answer = browser
        .send(
            &ui,
            Method::DELETE,
            &format!("/api/v1/identities/{identity}"),
            None,
        )
        .await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "last-sign-in-method");
}

#[test]
fn takes_a_path_of_the_ui_to_return_to() {
    let path = return_path(Some("/tickets?state=open"));

    assert_eq!(path.as_deref(), Some("/tickets?state=open"));
}

#[test]
fn refuses_to_return_to_another_site() {
    let refused: Vec<_> = [
        "//evil.example",
        "https://evil.example",
        "/\\evil.example",
        "tickets",
    ]
    .into_iter()
    .filter(|p| return_path(Some(p)).is_none())
    .collect();

    assert_eq!(refused.len(), 4, "{refused:?}");
}

#[test]
fn leaves_a_bearer_that_is_no_fournil_token_to_the_cookie() {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_static("Bearer proxy-token"),
    );

    let token = bearer_token(&headers);

    assert_eq!(token, None);
}

#[test]
fn derives_the_pkce_challenge_as_rfc_7636_does() {
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

    assert_eq!(
        super::challenge(verifier),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_start_a_link_from_another_site(pool: PgPool) {
    let provider = Provider::start().await;
    let ui = provider_instance(pool, &provider).await;
    let root = ui.root().await;
    let mut lured = Browser {
        origin: Some("https://evil.example"),
        ..root
    };

    let started = lured.submit(&ui, "/auth/sso/login", "link=true").await;

    assert_eq!(
        started.headers["location"],
        format!("{PUBLIC_URL}/account?error=start-again").as_str()
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_start_a_login_from_another_site(pool: PgPool) {
    let provider = Provider::start().await;
    let ui = provider_instance(pool, &provider).await;
    let mut lured = Browser {
        origin: Some("https://evil.example"),
        ..Browser::default()
    };

    let started = lured.submit(&ui, "/auth/sso/login", "").await;

    assert_eq!(
        started.headers["location"],
        format!("{PUBLIC_URL}/login?error=start-again").as_str()
    );
    assert!(lured.cookies.is_empty());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn joins_the_workspace_of_an_invitation_once_signed_in_through_a_provider(pool: PgPool) {
    let provider = Provider::start().await;
    provider.person("c1", "u-1", "ada@acme.example").await;
    let ui = provider_instance(pool, &provider).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let secret = invitation(&ui, &mut owner, "acme", "member").await;
    let mut browser = Browser::default();

    let landed = through_provider_with(
        &provider,
        &ui,
        &mut browser,
        "c1",
        &format!("invitation={secret}"),
    )
    .await;

    assert_eq!(landed, format!("{PUBLIC_URL}/w/acme"));
    let joined = browser
        .send(&ui, Method::GET, "/api/v1/workspaces/acme", None)
        .await;
    assert_eq!(joined.body["role"], "member");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn signs_in_and_names_the_invitation_that_no_longer_works(pool: PgPool) {
    let provider = Provider::start().await;
    provider.person("c1", "u-1", "ada@acme.example").await;
    let ui = provider_instance(pool, &provider).await;
    let mut browser = Browser::default();
    let unknown = "A".repeat(43);

    let landed = through_provider_with(
        &provider,
        &ui,
        &mut browser,
        "c1",
        &format!("invitation={unknown}"),
    )
    .await;

    assert_eq!(landed, format!("{PUBLIC_URL}/join?error=invalid-link"));
    assert_eq!(browser.reads(&ui).await, StatusCode::OK);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_link_whose_browser_signed_in_as_someone_else_meanwhile(pool: PgPool) {
    let provider = Provider::start().await;
    provider.person("c1", "u-1", "eve@elsewhere.example").await;
    let ui = provider_instance(pool, &provider).await;
    ui.account("ada@acme.example").await;
    let mut browser = ui.root().await;
    let started = browser.submit(&ui, "/auth/sso/login", "link=true").await;
    let authorize = Url::parse(started.headers["location"].to_str().unwrap()).unwrap();
    provider.authorize(&authorize);
    let state = authorize
        .query_pairs()
        .find_map(|(k, v)| (k == "state").then(|| v.into_owned()))
        .unwrap();
    browser.log_in(&ui, "ada@acme.example", PASSWORD).await;

    let back = browser
        .send(
            &ui,
            Method::GET,
            &format!("/auth/sso/callback?code=c1&state={state}"),
            None,
        )
        .await;

    assert_eq!(
        back.headers["location"],
        format!("{PUBLIC_URL}/account?error=session-required").as_str()
    );
    let session = browser
        .send(&ui, Method::GET, "/api/v1/session", None)
        .await;
    assert_eq!(session.body["user"]["identities"], json!([]));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_every_change_to_accounts_from_another_site(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (ada, _) = ui.account("ada@acme.example").await;
    let mut lured = Browser {
        origin: Some("https://evil.example"),
        ..ui.root().await
    };
    let changes = [
        (
            Method::PATCH,
            format!("/api/v1/users/{ada}"),
            Some(json!({"active": false})),
        ),
        (
            Method::POST,
            format!("/api/v1/users/{ada}/password-resets"),
            None,
        ),
        (Method::POST, "/api/v1/invitations".to_owned(), None),
        (
            Method::DELETE,
            format!("/api/v1/invitations/{}", Uuid::nil()),
            None,
        ),
        (
            Method::POST,
            "/api/v1/users".to_owned(),
            Some(
                json!({"invitation": "x", "email": "eve@acme.example", "password": "another long one"}),
            ),
        ),
        (
            Method::POST,
            "/api/v1/password-changes".to_owned(),
            Some(json!({"currentPassword": ROOT_PASSWORD, "password": "another long one"})),
        ),
        (
            Method::DELETE,
            format!("/api/v1/identities/{}", Uuid::nil()),
            None,
        ),
    ];

    for (method, uri, body) in changes {
        let answer = lured.send(&ui, method.clone(), &uri, body).await;

        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{method} {uri}");
        assert_eq!(answer.body["type"], "cross-site", "{method} {uri}");
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_reset_link_once_its_creator_is_no_admin(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (ada, _) = ui.account("ada@acme.example").await;
    let (grace, _) = ui.account("grace@acme.example").await;
    let mut root = ui.root().await;
    root.send(
        &ui,
        Method::PATCH,
        &format!("/api/v1/users/{grace}"),
        Some(json!({"admin": true})),
    )
    .await;
    let mut admin = ui.signed_in("grace@acme.example", PASSWORD).await;
    let reset = ui
        .link(&mut admin, &format!("/api/v1/users/{ada}/password-resets"))
        .await;
    root.send(
        &ui,
        Method::PATCH,
        &format!("/api/v1/users/{grace}"),
        Some(json!({"admin": false})),
    )
    .await;

    let answer = Browser::default()
        .send(
            &ui,
            Method::POST,
            "/api/v1/password-changes",
            Some(json!({"resetToken": reset, "password": "another long one"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer.body["type"], "invalid-link");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn takes_the_connections_address_when_the_proxys_header_is_missing(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let peer: std::net::SocketAddr = "192.0.2.7:51234".parse().unwrap();

    let ip = ui.auth.client_ip(&HeaderMap::new(), Some(peer));

    assert_eq!(ip, Some(peer.ip()));
}
