use axum::http::{Method, StatusCode};
use serde_json::json;
use sqlx::PgPool;

use crate::auth::tests::{Browser, Instance};

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_an_admin_set_the_exception_of_an_account(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (ada, _) = ui.account("ada@acme.example").await;
    let mut root = ui.root().await;
    let uri = format!("/api/v1/quota-exceptions/{ada}");

    let set = root
        .send(&ui, Method::PUT, &uri, Some(json!({"concurrentRuns": 3})))
        .await;

    assert_eq!(set.status, StatusCode::OK, "{:?}", set.body);
    let listed = root
        .send(&ui, Method::GET, "/api/v1/quota-exceptions", None)
        .await;
    assert_eq!(
        listed.body["items"],
        json!([{"userId": ada, "concurrentRuns": 3, "runMinutes": null}])
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn puts_an_account_back_under_the_quotas_of_the_instance(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (ada, _) = ui.account("ada@acme.example").await;
    let mut root = ui.root().await;
    let uri = format!("/api/v1/quota-exceptions/{ada}");
    root.send(&ui, Method::PUT, &uri, Some(json!({"runMinutes": 90})))
        .await;

    let deleted = root.send(&ui, Method::DELETE, &uri, None).await;

    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    let listed = root
        .send(&ui, Method::GET, "/api/v1/quota-exceptions", None)
        .await;
    assert_eq!(listed.body["total"], 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn shows_an_admin_the_quotas_of_the_configuration(pool: PgPool) {
    let ui = Instance::new(pool).await;

    let read = ui
        .root()
        .await
        .send(&ui, Method::GET, "/api/v1/default-quotas", None)
        .await;

    assert_eq!(read.body, json!({"concurrentRuns": 10, "runMinutes": 240}));
}

/// The status of every operation on the quotas, asked by `browser` for the account `user`.
async fn statuses(ui: &Instance, browser: &mut Browser, user: uuid::Uuid) -> Vec<StatusCode> {
    let exception = format!("/api/v1/quota-exceptions/{user}");
    let mut statuses = Vec::new();
    for (method, uri, body) in [
        (Method::GET, "/api/v1/default-quotas", None),
        (Method::GET, "/api/v1/quota-exceptions", None),
        (Method::PUT, &exception, Some(json!({"concurrentRuns": 99}))),
        (Method::DELETE, &exception, None),
    ] {
        statuses.push(browser.send(ui, method, uri, body).await.status);
    }
    statuses
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_the_quotas_to_an_account_that_is_no_instance_admin(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (ada, mut browser) = ui.account("ada@acme.example").await;

    let statuses = statuses(&ui, &mut browser, ada).await;

    assert_eq!(statuses, [StatusCode::FORBIDDEN; 4]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_the_quotas_to_the_api_token_of_an_admin(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (ada, _) = ui.account("ada@acme.example").await;
    let token = ui.token(&mut ui.root().await).await;

    let statuses = statuses(&ui, &mut Browser::script(&token), ada).await;

    assert_eq!(statuses, [StatusCode::FORBIDDEN; 4]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_an_exception_that_sets_nothing_or_no_run(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (ada, _) = ui.account("ada@acme.example").await;
    let mut root = ui.root().await;
    let uri = format!("/api/v1/quota-exceptions/{ada}");
    for body in [
        json!({}),
        json!({"concurrentRuns": 0}),
        json!({"runMinutes": 525_601}),
    ] {
        let answer = root.send(&ui, Method::PUT, &uri, Some(body.clone())).await;

        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn finds_no_account_to_set_the_exception_of(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let uri = format!("/api/v1/quota-exceptions/{}", uuid::Uuid::from_u128(1));

    let answer = ui
        .root()
        .await
        .send(&ui, Method::PUT, &uri, Some(json!({"concurrentRuns": 3})))
        .await;

    assert_eq!(answer.status, StatusCode::NOT_FOUND);
}
