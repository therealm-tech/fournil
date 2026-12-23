use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::api::providers::tests::{api_key, instance, local, passing, provider};
use crate::api::workspaces::tests::{SHOP, attach, team, workspace};
use crate::auth::tests::{Answer, Browser, Instance};

const DEFAULTS: &str = "/api/v1/workspaces/acme/defaults";
const PROFILES: &str = "/api/v1/workspaces/acme/profiles";
const BUDGETS: &str = "/api/v1/workspaces/acme/budgets";
const PROJECTS: &str = "/api/v1/workspaces/acme/projects";

/// Creates the budget `body` of `acme`, and returns its id.
pub(crate) async fn budget(ui: &Instance, owner: &mut Browser, body: Value) -> String {
    let answer = owner.send(ui, Method::POST, BUDGETS, Some(body)).await;
    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    answer.body["id"].as_str().unwrap().to_owned()
}

async fn small(ui: &Instance, owner: &mut Browser) -> String {
    let body = json!({"name": "small", "perTicketUsd": 3, "perDayUsd": 20});
    budget(ui, owner, body).await
}

/// Every role of `acme` on `model` of `provider`, in `budget`.
pub(crate) async fn defaults(
    ui: &Instance,
    owner: &mut Browser,
    provider: &str,
    model: &str,
    budget: Option<&str>,
) -> Answer {
    let choice = json!({"providerId": provider, "model": model});
    let body = json!({
        "models": {"specCheck": choice, "author": choice, "reviewer": choice},
        "budgetId": budget,
    });
    let answer = owner.send(ui, Method::PUT, DEFAULTS, Some(body)).await;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    answer
}

/// A profile whose author runs a model of `provider` with no price.
fn on_local(provider: &str, budget: Option<&str>) -> Value {
    json!({
        "name": "local",
        "models": {"author": {"providerId": provider, "model": "qwen3-coder"}},
        "budgetId": budget,
    })
}

async fn create(ui: &Instance, owner: &mut Browser, body: Value) -> Answer {
    owner.send(ui, Method::POST, PROFILES, Some(body)).await
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_default_models_from_a_viewer(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let (_, _, mut viewer) = team(&ui, "viewer").await;

    let answer = viewer.send(&ui, Method::GET, DEFAULTS, None).await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_defaults_never_set_with_none(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let answer = owner.send(&ui, Method::GET, DEFAULTS, None).await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body["budget"], Value::Null);
    assert_eq!(answer.body["models"]["author"], Value::Null);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_defaults_from_a_member_s_changes(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let (mut owner, _, mut member) = team(&ui, "member").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    let current = defaults(&ui, &mut owner, &id, "claude-opus-5-5", None).await;

    let answer = member
        .send(&ui, Method::PUT, DEFAULTS, Some(current.body))
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_budget_on_a_model_with_no_price(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let small = small(&ui, &mut owner).await;
    let local = provider(&ui, &mut owner, local(None)).await;

    let answer = create(&ui, &mut owner, on_local(&local, Some(&small))).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    let detail = answer.body["detail"].as_str().unwrap();
    assert!(detail.contains("qwen3-coder"), "{detail}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn takes_a_model_with_no_price_without_a_budget(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let local = provider(&ui, &mut owner, local(None)).await;

    let answer = create(&ui, &mut owner, on_local(&local, None)).await;

    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_budget_for_a_profile_following_a_default_with_no_price(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let small = small(&ui, &mut owner).await;
    let local = provider(&ui, &mut owner, local(None)).await;
    defaults(&ui, &mut owner, &local, "qwen3-coder", None).await;

    let answer = create(
        &ui,
        &mut owner,
        json!({"name": "careful", "budgetId": small}),
    )
    .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_a_profile_that_picks_nothing_four_attempts_and_no_budget(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let small = small(&ui, &mut owner).await;
    let id = provider(&ui, &mut owner, api_key()).await;
    defaults(&ui, &mut owner, &id, "claude-opus-5-5", Some(&small)).await;

    let answer = create(&ui, &mut owner, json!({"name": "fast"})).await;

    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    assert_eq!(answer.body["label"], "fournil::profile::fast");
    assert_eq!(answer.body["attempts"], 4);
    assert_eq!(answer.body["budget"], Value::Null);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn shows_a_profile_with_the_budget_it_picks(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let small = small(&ui, &mut owner).await;

    let answer = create(
        &ui,
        &mut owner,
        json!({"name": "fast", "attempts": 2, "budgetId": small}),
    )
    .await;

    assert_eq!(answer.body["attempts"], 2);
    assert_eq!(
        answer.body["budget"],
        json!({"id": small, "name": "small", "perTicketUsd": 3.0, "perDayUsd": 20.0})
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_budget_the_workspace_does_not_have(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let answer = create(
        &ui,
        &mut owner,
        json!({"name": "fast", "budgetId": uuid::Uuid::nil()}),
    )
    .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(answer.body["detail"].as_str().unwrap().contains("budgetId"));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_profile_named_defaults(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    defaults(&ui, &mut owner, &id, "claude-opus-5-5", None).await;

    let answer = create(&ui, &mut owner, json!({"name": "defaults"})).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_a_profile_s_name(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    defaults(&ui, &mut owner, &id, "claude-opus-5-5", None).await;
    create(&ui, &mut owner, json!({"name": "fast"})).await;

    let answer = owner
        .send(
            &ui,
            Method::PUT,
            &format!("{PROFILES}/fast"),
            Some(json!({"name": "faster"})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_default_models_with_no_price_that_profiles_with_a_budget_follow(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let small = small(&ui, &mut owner).await;
    let anthropic = provider(&ui, &mut owner, api_key()).await;
    let local = provider(&ui, &mut owner, local(None)).await;
    defaults(&ui, &mut owner, &anthropic, "claude-opus-5-5", None).await;
    create(&ui, &mut owner, json!({"name": "fast", "budgetId": small})).await;
    let choice = json!({"providerId": local, "model": "qwen3-coder"});
    let models = json!({"specCheck": choice, "author": choice, "reviewer": choice});

    let answer = owner
        .send(&ui, Method::PUT, DEFAULTS, Some(json!({"models": models})))
        .await;

    assert_eq!(answer.status, StatusCode::CONFLICT, "{:?}", answer.body);
    assert_eq!(answer.body["type"], "unpriced-profiles");
    assert_eq!(answer.body["detail"], "fast");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_model_its_provider_does_not_offer(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    let choice = json!({"providerId": id, "model": "gpt-5"});

    let answer = owner
        .send(
            &ui,
            Method::PUT,
            DEFAULTS,
            Some(json!({
                "models": {
                    "specCheck": choice, "author": choice, "reviewer": choice,
                },
            })),
        )
        .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(answer.body["detail"].as_str().unwrap().contains("gpt-5"));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn tells_the_board_a_workspace_without_defaults_starts_no_work(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    attach(&ui, &mut owner, "acme", SHOP).await;

    let answer = owner.send(&ui, Method::GET, PROJECTS, None).await;

    assert_eq!(answer.body["items"][0]["defaultModels"], false);
    assert_eq!(answer.body["items"][0]["budgets"], Value::Null);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_the_board_the_defaults_caps_once_set(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    attach(&ui, &mut owner, "acme", SHOP).await;
    let id = provider(&ui, &mut owner, api_key()).await;
    defaults(&ui, &mut owner, &id, "claude-opus-5-5", None).await;

    let answer = owner.send(&ui, Method::GET, PROJECTS, None).await;

    assert_eq!(answer.body["items"][0]["defaultModels"], true);
    assert_eq!(answer.body["items"][0]["budgets"]["attempts"], 4);
}
