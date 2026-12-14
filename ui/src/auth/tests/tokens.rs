use hmac::Mac as _;
use uuid::Uuid;

use super::*;
use crate::auth::token::{PREFIX, Tokens};

fn infra() -> RepoRef {
    RepoRef::new("corp", "ops/infra")
}

fn ui_reading(readable: &[RepoRef]) -> Ui {
    Ui::new(forge_reading_named(readable))
}

fn tokens(ui: &Ui) -> &Tokens {
    ui.auth.site.tokens().unwrap()
}

impl Ui {
    /// A token of `accounts`, valid for a day.
    fn token_of(&self, accounts: &[ForgeAccount]) -> String {
        tokens(self)
            .mint(accounts, Timestamp::now(), SignedDuration::from_hours(24))
            .token
            .expose()
            .to_owned()
    }

    async fn get_with(
        &self,
        uri: &str,
        authorization: &str,
        cookie: Option<&str>,
    ) -> Response<Body> {
        let mut request = Request::get(uri).header("authorization", authorization);
        if let Some(cookie) = cookie {
            request = request.header("cookie", cookie);
        }
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn create_token(
        &self,
        request: axum::http::request::Builder,
        body: Option<Value>,
    ) -> Response<Body> {
        let request = request.method("POST").uri("/api/v1/tokens");
        let request = match body {
            Some(body) => request
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        };
        self.send(request.unwrap()).await
    }

    /// `POST /api/v1/tokens` from the UI's own page, with a session of `accounts`.
    async fn create_token_for(
        &self,
        accounts: &[ForgeAccount],
        body: Option<Value>,
    ) -> Response<Body> {
        self.create_token(
            Request::builder()
                .header("origin", PUBLIC_URL)
                .header("cookie", session_of(accounts)),
            body,
        )
        .await
    }
}

/// `payload`, prefixed and signed under `key`.
fn signed_with(key: &cookie::Key, payload: &Value) -> String {
    let signed = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(payload.to_string()));
    let tag = URL_SAFE_NO_PAD.encode(cookie::mac(key, &signed).finalize().into_bytes());
    format!("{signed}.{tag}")
}

fn payload(v: u32, identities: &Value, exp: i64) -> Value {
    json!({"v": v, "id": Uuid::now_v7(), "identities": identities, "iat": 0, "exp": exp})
}

fn in_an_hour() -> i64 {
    (Timestamp::now() + SignedDuration::from_hours(1)).as_second()
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

#[tokio::test]
async fn reads_with_a_token_what_its_identities_read_on_both_forges() {
    let ui = ui_reading(&[shop(), infra()]);
    let token = ui.token_of(&[ada(), grace()]);

    let response = ui
        .get_with("/api/v1/repositories", &bearer(&token), None)
        .await;

    assert_eq!(
        repository_ids(&json_of(response).await),
        ["github:acme/shop", "corp:ops/infra"]
    );
}

#[tokio::test]
async fn verifies_a_token_without_asking_the_forge_whose_it_is() {
    let mut forge = forge_reading_named(&[shop()]);
    forge.expect_identify().never();
    let ui = Ui::new(forge);
    let token = ui.token_of(&[ada()]);

    let response = ui
        .get_with("/api/v1/repositories", &bearer(&token), None)
        .await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn ignores_an_identity_on_a_forge_no_longer_configured() {
    let ui = ui_reading(&[shop()]);
    let gone = ForgeAccount {
        forge: ForgeId("gitea".into()),
        id: 1,
        login: "ada".into(),
    };
    let token = ui.token_of(&[ada(), gone]);

    let response = ui
        .get_with("/api/v1/repositories", &bearer(&token), None)
        .await;

    assert_eq!(
        repository_ids(&json_of(response).await),
        ["github:acme/shop"]
    );
}

#[tokio::test]
async fn refuses_every_token_that_proves_nothing_with_one_answer() {
    let ui = Ui::built(
        forge_reading(&[shop()]),
        &[],
        PUBLIC_URL,
        "acme/shop",
        Vec::new(),
        Some(MASTER_KEY.as_slice()),
        |config| {
            config
                .ui
                .revoked_tokens
                .insert("0193c4e2-7b5a-7c3e-9f1d-2a4b6c8d0e1f".parse().unwrap());
        },
    );
    let key = keys().token;
    let ada_only = json!([{"forge": "github", "accountId": "42"}]);
    let genuine = ui.token_of(&[ada()]);
    let (signed, tag) = genuine.rsplit_once('.').unwrap();
    let other = signed_with(&key, &payload(1, &ada_only, in_an_hour()));
    let (_, other_tag) = other.rsplit_once('.').unwrap();
    let flipped = if tag.starts_with('A') { "B" } else { "A" };
    let session = session_of(&[ada()]);
    let (_, session_value) = session.split_once('=').unwrap();
    let mut revoked = payload(1, &ada_only, in_an_hour());
    revoked["id"] = json!("0193c4e2-7b5a-7c3e-9f1d-2a4b6c8d0e1f");
    let cases = [
        ("a changed tag", format!("{signed}.{flipped}{}", &tag[1..])),
        ("a changed payload", format!("{signed}A.{tag}")),
        ("another token's tag", format!("{signed}.{other_tag}")),
        (
            "a cookie key",
            signed_with(&keys().session, &payload(1, &ada_only, in_an_hour())),
        ),
        ("a session cookie", session_value.to_owned()),
        (
            "a session cookie with the prefix",
            format!("{PREFIX}{session_value}"),
        ),
        ("no prefix", genuine[PREFIX.len()..].to_owned()),
        (
            "an unknown version",
            signed_with(&key, &payload(2, &ada_only, in_an_hour())),
        ),
        (
            "an expiry passed",
            signed_with(&key, &payload(1, &ada_only, 1)),
        ),
        ("a revoked id", signed_with(&key, &revoked)),
        (
            "no identity on a configured forge",
            signed_with(
                &key,
                &payload(
                    1,
                    &json!([{"forge": "gitea", "accountId": "1"}]),
                    in_an_hour(),
                ),
            ),
        ),
    ];
    let anonymous = json_of(ui.get("/api/v1/repositories", None).await).await;

    for (case, token) in cases {
        let response = ui
            .get_with("/api/v1/repositories", &bearer(&token), None)
            .await;

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{case}");
        assert_eq!(json_of(response).await, anonymous, "{case}");
    }
}

#[tokio::test]
async fn refuses_a_token_offered_as_a_session_cookie() {
    let ui = ui_reading(&[shop()]);
    let token = ui.token_of(&[ada()]);
    let cookie = format!("{SECURE_SESSION_COOKIE}={}", &token[PREFIX.len()..]);

    let response = ui.get("/api/v1/repositories", Some(&cookie)).await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn refuses_a_token_when_the_ui_runs_without_a_session_key_file() {
    let ui = Ui::built(
        forge_reading(&[shop()]),
        &[],
        PUBLIC_URL,
        "acme/shop",
        Vec::new(),
        None,
        |_| {},
    );
    let token = signed_with(
        &keys().token,
        &payload(
            1,
            &json!([{"forge": "github", "accountId": "42"}]),
            in_an_hour(),
        ),
    );

    let response = ui
        .get_with("/api/v1/repositories", &bearer(&token), None)
        .await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn takes_the_bearer_over_the_session_cookie() {
    let ui = ui_reading(&[shop()]);

    let response = ui
        .get_with(
            "/api/v1/repositories",
            "Bearer fournil_nothing.valid",
            Some(&session_of(&[ada()])),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn tells_a_token_its_account_ids_without_logins() {
    let ui = ui_reading(&[shop()]);
    let token = ui.token_of(&[ada()]);

    let response = ui.get_with("/api/v1/session", &bearer(&token), None).await;

    assert_eq!(
        json_of(response).await["identities"],
        json!([{"forgeId": "github", "accountId": "42"}])
    );
}

#[tokio::test]
async fn tells_whether_it_creates_tokens() {
    let ui = ui_reading(&[shop()]);

    let response = ui.get("/api/v1/session", None).await;

    assert_eq!(json_of(response).await["canCreateTokens"], true);
}

#[tokio::test]
async fn creates_a_token_holding_every_identity_of_the_session() {
    let ui = ui_reading(&[shop(), infra()]);

    let response = ui.create_token_for(&[ada(), grace()], None).await;

    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(response.headers().get(LOCATION).is_none());
    let created = json_of(response).await;
    assert_eq!(
        created["identities"],
        json!([
            {"forgeId": "corp", "accountId": "7", "login": "grace"},
            {"forgeId": "github", "accountId": "42", "login": "ada"},
        ])
    );
    let verified = tokens(&ui)
        .verify(created["token"].as_str().unwrap(), Timestamp::now())
        .unwrap();
    assert_eq!(verified.id.to_string(), created["id"]);
    assert_eq!(
        verified.identities,
        [(ForgeId("corp".into()), 7), (ForgeId("github".into()), 42)]
    );
}

#[tokio::test]
async fn creates_a_token_for_thirty_days_by_default() {
    let ui = ui_reading(&[shop()]);
    let before = Timestamp::now();

    let response = ui.create_token_for(&[ada()], None).await;

    let created = json_of(response).await;
    let expires: Timestamp = created["expiresAt"].as_str().unwrap().parse().unwrap();
    let lifetime = expires.duration_since(before);
    assert!(
        lifetime >= SignedDuration::from_hours(30 * 24)
            && lifetime < SignedDuration::from_hours(30 * 24 + 1),
        "{lifetime}"
    );
}

#[tokio::test]
async fn creates_a_token_for_the_days_asked() {
    let ui = ui_reading(&[shop()]);
    let before = Timestamp::now();

    let response = ui
        .create_token_for(&[ada()], Some(json!({"expiresInDays": 90})))
        .await;

    let created = json_of(response).await;
    let expires: Timestamp = created["expiresAt"].as_str().unwrap().parse().unwrap();
    assert!(expires.duration_since(before) >= SignedDuration::from_hours(90 * 24));
}

#[tokio::test]
async fn refuses_a_lifetime_outside_one_to_ninety_days() {
    let ui = ui_reading(&[shop()]);

    for days in [0, 91, -1] {
        let response = ui
            .create_token_for(&[ada()], Some(json!({"expiresInDays": days})))
            .await;

        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{days} days"
        );
    }
}

#[tokio::test]
async fn refuses_to_create_a_token_from_a_token() {
    let ui = ui_reading(&[shop()]);
    let token = ui.token_of(&[ada()]);

    let response = ui
        .create_token(
            Request::builder().header("authorization", bearer(&token)),
            None,
        )
        .await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(json_of(response).await["type"], "session-required");
}

#[tokio::test]
async fn refuses_to_create_a_token_for_a_page_of_another_site() {
    let ui = ui_reading(&[shop()]);

    let response = ui
        .create_token(
            Request::builder()
                .header("origin", "https://evil.example")
                .header("cookie", session_of(&[ada()])),
            None,
        )
        .await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(json_of(response).await["type"], "cross-site");
}

#[tokio::test]
async fn refuses_to_create_a_token_without_a_session_key_file() {
    let ui = Ui::built(
        forge_reading(&[shop()]),
        &[],
        PUBLIC_URL,
        "acme/shop",
        Vec::new(),
        None,
        |_| {},
    );

    let response = ui.create_token_for(&[ada()], None).await;

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(json_of(response).await["type"], "tokens-disabled");
}

#[tokio::test]
async fn refuses_to_create_a_token_without_a_session() {
    let ui = ui_reading(&[shop()]);

    let response = ui
        .create_token(Request::builder().header("origin", PUBLIC_URL), None)
        .await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn keeps_the_token_out_of_the_logs() {
    let (logs, _guard) = capture_logs();
    let ui = ui_reading(&[shop()]);
    let created = json_of(ui.create_token_for(&[ada()], None).await).await;
    let token = created["token"].as_str().unwrap().to_owned();
    ui.get_with("/api/v1/repositories", &bearer(&token), None)
        .await;
    listen_afresh(&logs);
    let created = json_of(ui.create_token_for(&[ada()], None).await).await;
    let token = created["token"].as_str().unwrap().to_owned();

    ui.get_with("/api/v1/repositories", &bearer(&token), None)
        .await;

    let logs = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("created an API token"), "{logs}");
    assert!(logs.contains("authenticated an API token"), "{logs}");
    let (payload, tag) = token.rsplit_once('.').unwrap();
    for (name, value) in [
        ("token", token.as_str()),
        ("payload", payload),
        ("tag", tag),
    ] {
        assert!(!logs.contains(value), "the {name} was logged");
    }
}
