use axum::http::{Method, StatusCode};
use domain::ports::PortError;
use notifier_webhook::MockChat;
use serde_json::{Value, json};
use sqlx::PgPool;
use store_postgres::credentials::OpeningKey;

use crate::api::workspaces::tests::{team, workspace};
use crate::auth::limiter::CHECKS_PER_ACCOUNT;
use crate::auth::tests::{Answer, Browser, CHAT_HOST, Instance, MODEL_HOST};
use crate::models::{MockProviderCheck, Models};

const WEBHOOKS: &str = "/api/v1/workspaces/acme/webhooks";
const URL: &str = "https://hooks.slack.com/services/T0/B0/s3cr3t";

async fn instance(pool: PgPool, chat: MockChat) -> Instance {
    let key = OpeningKey::generate().sealing_key().clone();
    let models = Models::mocked(Some(key), MockProviderCheck::new(), Vec::new()).with_chat(chat);
    Instance::with_models(pool, models).await
}

fn taking() -> MockChat {
    let mut chat = MockChat::new();
    chat.expect_post()
        .returning(|_, _, _| Box::pin(async { Ok(()) }));
    chat
}

fn untouched() -> MockChat {
    let mut chat = MockChat::new();
    chat.expect_post().never();
    chat
}

fn slack(name: &str) -> Value {
    json!({"name": name, "kind": "slack", "url": URL})
}

async fn create(ui: &Instance, browser: &mut Browser, body: Value) -> Answer {
    browser.send(ui, Method::POST, WEBHOOKS, Some(body)).await
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn never_shows_a_url(pool: PgPool) {
    let ui = instance(pool, taking()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let created = create(&ui, &mut owner, slack("team")).await;

    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let list = owner.send(&ui, Method::GET, WEBHOOKS, None).await;
    assert_eq!(list.body["items"][0]["name"], "team");
    for body in [created.body, list.body] {
        assert!(!body.to_string().contains("hooks.slack.com"), "{body}");
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn saves_nothing_a_chat_does_not_take(pool: PgPool) {
    let mut chat = MockChat::new();
    chat.expect_post()
        .returning(|_, _, _| Box::pin(async { Err(PortError::Denied("answered 404".to_owned())) }));
    let ui = instance(pool, chat).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let answer = create(&ui, &mut owner, slack("team")).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        answer.body["detail"],
        "url: the chat no longer knows this webhook: it was revoked or deleted"
    );
    let list = owner.send(&ui, Method::GET, WEBHOOKS, None).await;
    assert_eq!(list.body["total"], 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_an_address_of_the_network_without_calling_it(pool: PgPool) {
    let ui = instance(pool, untouched()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let mut body = slack("team");
    body["url"] = json!("https://169.254.169.254/s3cr3t");

    let answer = create(&ui, &mut owner, body).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    let detail = answer.body["detail"].as_str().unwrap();
    assert!(detail.starts_with("url: "), "{detail}");
    assert!(!detail.contains("s3cr3t"), "{detail}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_host_allowed_for_models_and_forges_alone(pool: PgPool) {
    let ui = instance(pool, untouched()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let mut body = slack("team");
    body["url"] = json!(format!("https://{MODEL_HOST}/admin/flush"));

    let answer = create(&ui, &mut owner, body).await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn accepts_a_host_the_operator_allows(pool: PgPool) {
    let ui = instance(pool, taking()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let mut body = slack("team");
    body["url"] = json!(format!("https://{CHAT_HOST}/hooks/x"));

    let answer = create(&ui, &mut owner, body).await;

    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn posts_nothing_for_a_name_already_used(pool: PgPool) {
    let mut chat = MockChat::new();
    chat.expect_post()
        .times(1)
        .returning(|_, _, _| Box::pin(async { Ok(()) }));
    let ui = instance(pool, chat).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    create(&ui, &mut owner, slack("team")).await;

    let answer = create(&ui, &mut owner, slack("team")).await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "name-taken");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn renames_a_webhook_without_posting_to_it(pool: PgPool) {
    let mut chat = MockChat::new();
    chat.expect_post()
        .times(1)
        .returning(|_, _, _| Box::pin(async { Ok(()) }));
    let ui = instance(pool, chat).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let created = create(&ui, &mut owner, slack("team")).await;
    let path = format!("{WEBHOOKS}/{}", created.body["id"].as_str().unwrap());

    let renamed = owner
        .send(&ui, Method::PATCH, &path, Some(json!({"name": "ops"})))
        .await;

    assert_eq!(renamed.status, StatusCode::OK, "{:?}", renamed.body);
    assert_eq!(renamed.body["name"], "ops");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn deletes_a_webhook(pool: PgPool) {
    let ui = instance(pool, taking()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let created = create(&ui, &mut owner, slack("team")).await;
    let path = format!("{WEBHOOKS}/{}", created.body["id"].as_str().unwrap());

    let deleted = owner.send(&ui, Method::DELETE, &path, None).await;

    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    let one = owner.send(&ui, Method::GET, &path, None).await;
    assert_eq!(one.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_webhooks_from_a_member(pool: PgPool) {
    let ui = instance(pool, untouched()).await;
    let (_, _, mut member) = team(&ui, "member").await;

    let list = member.send(&ui, Method::GET, WEBHOOKS, None).await;
    let created = create(&ui, &mut member, slack("team")).await;

    assert_eq!(list.status, StatusCode::FORBIDDEN);
    assert_eq!(created.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn bounds_how_often_a_workspace_makes_fournil_post(pool: PgPool) {
    let ui = instance(pool, taking()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let created = create(&ui, &mut owner, slack("team")).await;
    let path = format!("{WEBHOOKS}/{}", created.body["id"].as_str().unwrap());
    let replace = Some(json!({"url": URL}));
    for _ in 1..CHECKS_PER_ACCOUNT {
        owner.send(&ui, Method::PATCH, &path, replace.clone()).await;
    }

    let refused = owner.send(&ui, Method::PATCH, &path, replace).await;

    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
}
