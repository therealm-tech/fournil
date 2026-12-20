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

fn budget(unit: &str) -> Value {
    json!({"unit": unit, "perTicket": 10, "attempts": 4, "perDay": 80, "perMilestone": null})
}

/// Every role of `acme` on `model` of `provider`, counted in `unit`.
pub(crate) async fn defaults(
    ui: &Instance,
    owner: &mut Browser,
    provider: &str,
    model: &str,
    unit: &str,
) -> Answer {
    let choice = json!({"providerId": provider, "model": model});
    let mut budget = budget(unit);
    budget["perRelease"] = json!(5);
    let answer = owner
        .send(
            ui,
            Method::PUT,
            DEFAULTS,
            Some(json!({
                "models": {
                    "specCheck": choice, "author": choice, "reviewer": choice, "releaser": choice,
                },
                "budget": budget,
            })),
        )
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    answer
}

async fn create(ui: &Instance, owner: &mut Browser, body: Value) -> Answer {
    owner.send(ui, Method::POST, PROFILES, Some(body)).await
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn shows_a_viewer_every_budget(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let (mut owner, _, mut viewer) = team(&ui, "viewer").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    defaults(&ui, &mut owner, &id, "claude-opus-5-5", "usd").await;
    create(&ui, &mut owner, json!({"name": "fast"})).await;

    let answer = viewer.send(&ui, Method::GET, BUDGETS, None).await;

    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    assert_eq!(answer.body["total"], 2);
    assert_eq!(answer.body["items"][0]["profileName"], Value::Null);
    assert_eq!(answer.body["items"][0]["budget"]["perRelease"], 5.0);
    assert_eq!(answer.body["items"][1]["profileName"], "fast");
    assert!(!answer.body.to_string().contains(&id), "{:?}", answer.body);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn names_the_models_without_a_price_a_budget_in_tokens_runs_with(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let anthropic = provider(&ui, &mut owner, api_key()).await;
    let local = provider(&ui, &mut owner, local(None)).await;
    defaults(&ui, &mut owner, &anthropic, "claude-opus-5-5", "usd").await;
    create(
        &ui,
        &mut owner,
        json!({
            "name": "local",
            "models": {"author": {"providerId": local, "model": "qwen3-coder"}},
            "budget": budget("tokens"),
        }),
    )
    .await;

    let answer = owner.send(&ui, Method::GET, BUDGETS, None).await;

    assert_eq!(answer.body["items"][0]["unpriced"], json!([]));
    assert_eq!(
        answer.body["items"][1]["unpriced"],
        json!([{"providerName": "Local", "model": "qwen3-coder"}])
    );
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
    assert_eq!(answer.body["models"]["releaser"], Value::Null);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_defaults_from_a_member_s_changes(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let (mut owner, _, mut member) = team(&ui, "member").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    let current = defaults(&ui, &mut owner, &id, "claude-opus-5-5", "usd").await;

    let answer = member
        .send(&ui, Method::PUT, DEFAULTS, Some(current.body))
        .await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_dollar_profile_on_a_model_with_no_price(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let anthropic = provider(&ui, &mut owner, api_key()).await;
    let local = provider(&ui, &mut owner, local(None)).await;
    defaults(&ui, &mut owner, &anthropic, "claude-opus-5-5", "usd").await;

    let answer = create(
        &ui,
        &mut owner,
        json!({
            "name": "local",
            "models": {"author": {"providerId": local, "model": "qwen3-coder"}},
            "budget": budget("usd"),
        }),
    )
    .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer.body["detail"]
            .as_str()
            .unwrap()
            .contains("qwen3-coder")
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_dollar_profile_following_a_default_with_no_price(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let local = provider(&ui, &mut owner, local(None)).await;
    defaults(&ui, &mut owner, &local, "qwen3-coder", "tokens").await;

    let answer = create(
        &ui,
        &mut owner,
        json!({"name": "careful", "budget": budget("usd")}),
    )
    .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_a_new_profile_the_default_budget(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    defaults(&ui, &mut owner, &id, "claude-opus-5-5", "usd").await;

    let answer = create(
        &ui,
        &mut owner,
        json!({"name": "fast", "models": {"author": {"providerId": id, "model": "claude-haiku-5-5"}}}),
    )
    .await;

    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    assert_eq!(answer.body["label"], "fournil::profile::fast");
    assert_eq!(answer.body["budget"]["unit"], "usd");
    assert_eq!(answer.body["budget"]["perDay"], 80.0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_profile_named_defaults(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    defaults(&ui, &mut owner, &id, "claude-opus-5-5", "usd").await;

    let answer = create(&ui, &mut owner, json!({"name": "defaults"})).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_a_profile_s_name(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = provider(&ui, &mut owner, api_key()).await;
    defaults(&ui, &mut owner, &id, "claude-opus-5-5", "usd").await;
    create(&ui, &mut owner, json!({"name": "fast"})).await;

    let answer = owner
        .send(
            &ui,
            Method::PUT,
            &format!("{PROFILES}/fast"),
            Some(json!({"name": "faster", "budget": budget("usd")})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_default_models_with_no_price_that_dollar_profiles_follow(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let anthropic = provider(&ui, &mut owner, api_key()).await;
    let local = provider(&ui, &mut owner, local(None)).await;
    defaults(&ui, &mut owner, &anthropic, "claude-opus-5-5", "tokens").await;
    create(
        &ui,
        &mut owner,
        json!({"name": "fast", "budget": budget("usd")}),
    )
    .await;
    let choice = json!({"providerId": local, "model": "qwen3-coder"});

    let answer = owner
        .send(
            &ui,
            Method::PUT,
            DEFAULTS,
            Some(json!({
                "models": {
                    "specCheck": choice, "author": choice, "reviewer": choice, "releaser": choice,
                },
                "budget": {"unit": "tokens", "perTicket": 1_000_000, "attempts": 4,
                           "perRelease": 100_000},
            })),
        )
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
                    "specCheck": choice, "author": choice, "reviewer": choice, "releaser": choice,
                },
                "budget": {"unit": "usd", "perTicket": 10, "attempts": 4, "perRelease": 5},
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
    defaults(&ui, &mut owner, &id, "claude-opus-5-5", "usd").await;

    let answer = owner.send(&ui, Method::GET, PROJECTS, None).await;

    assert_eq!(answer.body["items"][0]["defaultModels"], true);
    assert_eq!(answer.body["items"][0]["budgets"]["attempts"], 4);
}
