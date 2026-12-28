use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use std::sync::LazyLock;

use domain::secret::Secret;
use sqlx::PgPool;
use store_postgres::credentials::{Keyring, OpeningKey};
use store_postgres::providers::ModelProviders;
use uuid::Uuid;

use crate::api::workspaces::tests::{team, workspace};
use crate::auth::limiter::CHECKS_PER_ACCOUNT;
use crate::auth::tests::{Answer, Browser, Instance, MODEL_HOST};
use crate::models::{CatalogueModel, CheckFailure, MockProviderCheck, Models, Probe};

const PROVIDERS: &str = "/api/v1/workspaces/acme/model-providers";
const API_KEY: &str = "sk-ant-api03-secret";

pub(crate) fn anthropic() -> Vec<CatalogueModel> {
    let priced = |id: &str, input, output| CatalogueModel {
        id: id.to_owned(),
        input_usd_per_mtok: Some(input),
        output_usd_per_mtok: Some(output),
    };
    vec![
        priced("claude-haiku-5-5", 0.1, 0.5),
        priced("claude-opus-5-5", 4.0, 20.0),
    ]
}

/// The key pair whose public key the [`instance`] seals to.
static OPENING: LazyLock<OpeningKey> = LazyLock::new(OpeningKey::generate);

/// A UI with the public key and pi's Anthropic models, whose checks `check` answers.
pub(crate) async fn instance(pool: PgPool, check: MockProviderCheck) -> Instance {
    let key = OPENING.sealing_key().clone();
    Instance::with_models(pool, Models::mocked(Some(key), check, anthropic())).await
}

/// A check that proves every provider, as often as asked.
pub(crate) fn passing() -> MockProviderCheck {
    let mut check = MockProviderCheck::new();
    check
        .expect_check()
        .returning(|_| Box::pin(async { Ok(()) }));
    check
}

pub(crate) async fn create(ui: &Instance, browser: &mut Browser, body: Value) -> Answer {
    browser.send(ui, Method::POST, PROVIDERS, Some(body)).await
}

pub(crate) fn api_key() -> Value {
    json!({"name": "Anthropic", "kind": "anthropicApiKey", "credential": API_KEY})
}

/// An OpenAI-compatible provider with one model, priced or not.
pub(crate) fn local(price: Option<f64>) -> Value {
    json!({
        "name": "Local",
        "kind": "openaiCompatible",
        "baseUrl": format!("https://{MODEL_HOST}/v1"),
        "models": [{"id": "qwen3-coder", "inputUsdPerMtok": price, "outputUsdPerMtok": price}],
    })
}

/// The id of the provider `body` creates in `acme`.
pub(crate) async fn provider(ui: &Instance, owner: &mut Browser, body: Value) -> String {
    let answer = create(ui, owner, body).await;
    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    answer.body["id"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn proves_an_api_key_before_storing_it(pool: PgPool) {
    let mut check = MockProviderCheck::new();
    check
        .expect_check()
        .withf(|probe| matches!(probe, Probe::AnthropicApiKey(key) if key.expose() == API_KEY))
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));
    let ui = instance(pool, check).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let answer = create(&ui, &mut owner, api_key()).await;

    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    assert_eq!(answer.body["credentialStored"], true);
    assert!(
        !answer.body.to_string().contains(API_KEY),
        "{:?}",
        answer.body
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn seals_a_credential_that_its_private_key_opens(pool: PgPool) {
    let ui = instance(pool.clone(), passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let id = provider(&ui, &mut owner, api_key()).await;

    let id = Uuid::parse_str(&id).unwrap();
    let workspace = sqlx::query_scalar("SELECT workspace_id FROM model_providers WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let keyring = Keyring::new(OPENING.clone(), Vec::new(), None);
    let opened = ModelProviders::new(pool)
        .credential(&keyring, workspace, id)
        .await
        .unwrap();
    assert_eq!(opened.map(|o| o.credential), Some(Secret::new(API_KEY)));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn never_shows_a_stored_credential(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;

    let list = owner.send(&ui, Method::GET, PROVIDERS, None).await;
    let one = owner
        .send(&ui, Method::GET, &format!("{PROVIDERS}/{id}"), None)
        .await;

    assert_eq!(list.body["items"][0]["credentialStored"], true);
    for body in [list.body, one.body] {
        assert!(!body.to_string().contains(API_KEY), "{body:?}");
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn saves_nothing_the_provider_refuses(pool: PgPool) {
    let mut check = MockProviderCheck::new();
    check
        .expect_check()
        .returning(|_| Box::pin(async { Err(CheckFailure::Refused) }));
    let ui = instance(pool, check).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let answer = create(&ui, &mut owner, api_key()).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer.body["detail"]
            .as_str()
            .unwrap()
            .starts_with("credential")
    );
    let list = owner.send(&ui, Method::GET, PROVIDERS, None).await;
    assert_eq!(list.body["total"], 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_base_url_the_operator_did_not_allow_without_calling_it(pool: PgPool) {
    let mut check = MockProviderCheck::new();
    check.expect_check().never();
    let ui = instance(pool, check).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let mut body = local(None);
    body["baseUrl"] = json!("https://169.254.169.254/latest");

    let answer = create(&ui, &mut owner, body).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer.body["detail"]
            .as_str()
            .unwrap()
            .starts_with("baseUrl")
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_stored_credential_when_a_change_leaves_it_out(pool: PgPool) {
    let mut check = MockProviderCheck::new();
    check
        .expect_check()
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));
    let ui = instance(pool, check).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;

    let answer = owner
        .send(
            &ui,
            Method::PATCH,
            &format!("{PROVIDERS}/{id}"),
            Some(json!({"name": "Anthropic, team account"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    assert_eq!(answer.body["name"], "Anthropic, team account");
    assert_eq!(answer.body["credentialStored"], true);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_pi_s_anthropic_models_with_their_prices(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;

    let answer = owner
        .send(&ui, Method::GET, &format!("{PROVIDERS}/{id}/models"), None)
        .await;

    assert_eq!(answer.body["total"], 2);
    assert_eq!(answer.body["items"][1]["id"], "claude-opus-5-5");
    assert_eq!(answer.body["items"][1]["outputUsdPerMtok"], 20.0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_providers_from_a_member(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let (_, _, mut member) = team(&ui, "member").await;

    let answer = member.send(&ui, Method::GET, PROVIDERS, None).await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_delete_a_provider_the_defaults_use(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    crate::api::profiles::tests::defaults(&ui, &mut owner, &id, "claude-opus-5-5", None).await;

    let answer = owner
        .send(&ui, Method::DELETE, &format!("{PROVIDERS}/{id}"), None)
        .await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "provider-in-use");
    assert_eq!(answer.body["detail"], "defaults");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn creates_no_provider_without_a_public_key(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let answer = create(&ui, &mut owner, api_key()).await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "no-credentials-key");
}

/// An OpenAI-compatible provider at `https://{MODEL_HOST}/v1` with the key `STORED_KEY`.
fn keyed() -> Value {
    let mut body = local(None);
    body["credential"] = json!(STORED_KEY);
    body
}

const STORED_KEY: &str = "sk-stored";

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn asks_for_the_key_again_with_a_new_base_url(pool: PgPool) {
    let mut check = MockProviderCheck::new();
    check
        .expect_check()
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));
    let ui = instance(pool, check).await;
    let (mut owner, _, mut admin) = team(&ui, "admin").await;
    let id = provider(&ui, &mut owner, keyed()).await;

    let answer = admin
        .send(
            &ui,
            Method::PATCH,
            &format!("{PROVIDERS}/{id}"),
            Some(json!({"baseUrl": format!("https://{MODEL_HOST}/other-tenant/v1")})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer.body["detail"]
            .as_str()
            .unwrap()
            .starts_with("credential"),
        "{:?}",
        answer.body
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn proves_a_new_base_url_with_the_key_sent_along(pool: PgPool) {
    let moved = format!("https://{MODEL_HOST}/v2");
    let mut check = MockProviderCheck::new();
    check
        .expect_check()
        .withf(|probe| {
            matches!(probe, Probe::OpenaiCompatible { key: Some(key), .. }
                if key.expose() == STORED_KEY)
        })
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));
    let expected = moved.clone();
    check
        .expect_check()
        .withf(move |probe| {
            matches!(probe, Probe::OpenaiCompatible { base_url, key: Some(key) }
                if base_url.as_str() == expected && key.expose() == "sk-new")
        })
        .times(1)
        .returning(|_| Box::pin(async { Ok(()) }));
    let ui = instance(pool, check).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, keyed()).await;

    let answer = owner
        .send(
            &ui,
            Method::PATCH,
            &format!("{PROVIDERS}/{id}"),
            Some(json!({"baseUrl": moved, "credential": "sk-new"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    assert_eq!(answer.body["baseUrl"], moved);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn moves_a_provider_with_no_key_to_a_new_base_url(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, local(None)).await;
    let moved = format!("https://{MODEL_HOST}/v2");

    let answer = owner
        .send(
            &ui,
            Method::PATCH,
            &format!("{PROVIDERS}/{id}"),
            Some(json!({"baseUrl": moved})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    assert_eq!(answer.body["baseUrl"], moved);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_a_refused_credential_out_of_the_error(pool: PgPool) {
    let mut check = MockProviderCheck::new();
    check.expect_check().never();
    let ui = instance(pool, check).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let long = format!("sk-ant-api03-{}", "x".repeat(4100));

    let answer = create(
        &ui,
        &mut owner,
        json!({"name": "Anthropic", "kind": "anthropicApiKey", "credential": long}),
    )
    .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        !answer.body.to_string().contains("sk-ant-api03-"),
        "the 422 echoes the credential"
    );
}

/// The owner of `acme` has used every check its account has, on providers named `Anthropic 0`
/// to `Anthropic 9`.
async fn checked_ten_times(ui: &Instance) -> Browser {
    let mut owner = ui.root().await;
    workspace(ui, &mut owner, "acme").await;
    for n in 0..CHECKS_PER_ACCOUNT {
        let mut body = api_key();
        body["name"] = json!(format!("Anthropic {n}"));
        provider(ui, &mut owner, body).await;
    }
    owner
}

fn assert_waits(answer: &Answer) {
    assert_eq!(
        answer.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{:?}",
        answer.body
    );
    assert_eq!(answer.body["type"], "too-many-checks");
    let retry: u64 = answer.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=600).contains(&retry), "{retry}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn makes_an_account_wait_after_ten_provider_checks(pool: PgPool) {
    let mut check = MockProviderCheck::new();
    check
        .expect_check()
        .times(CHECKS_PER_ACCOUNT as usize)
        .returning(|_| Box::pin(async { Ok(()) }));
    let ui = instance(pool, check).await;
    let mut owner = checked_ten_times(&ui).await;

    let answer = create(&ui, &mut owner, api_key()).await;

    assert_waits(&answer);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn counts_provider_checks_across_replicas(pool: PgPool) {
    let mut check = MockProviderCheck::new();
    check
        .expect_check()
        .times(CHECKS_PER_ACCOUNT as usize)
        .returning(|_| Box::pin(async { Ok(()) }));
    let models = [check, MockProviderCheck::new()]
        .map(|check| Models::mocked(Some(OPENING.sealing_key().clone()), check, Vec::new()));
    let (one, other) = Instance::replicas(pool, models).await;
    let mut owner = checked_ten_times(&one).await;

    let answer = create(&other, &mut owner, api_key()).await;

    assert_waits(&answer);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn counts_a_replaced_credential_as_a_check(pool: PgPool) {
    let mut check = MockProviderCheck::new();
    check
        .expect_check()
        .times(CHECKS_PER_ACCOUNT as usize)
        .returning(|_| Box::pin(async { Ok(()) }));
    let ui = instance(pool, check).await;
    let mut owner = checked_ten_times(&ui).await;
    let list = owner.send(&ui, Method::GET, PROVIDERS, None).await;
    let id = list.body["items"][0]["id"].as_str().unwrap().to_owned();

    let answer = owner
        .send(
            &ui,
            Method::PATCH,
            &format!("{PROVIDERS}/{id}"),
            Some(json!({"credential": "sk-ant-api03-other"})),
        )
        .await;

    assert_waits(&answer);
}
