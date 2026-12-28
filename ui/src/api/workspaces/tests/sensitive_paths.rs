use axum::http::{Method, StatusCode};
use domain::config::default_sensitive_paths;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{team, workspace};
use crate::auth::tests::{Browser, Instance};

const PATHS: &str = "/api/v1/workspaces/acme/sensitive-paths";

async fn set(ui: &Instance, browser: &mut Browser, paths: &[&str]) -> StatusCode {
    let body = Some(json!({ "paths": paths }));
    browser.send(ui, Method::PUT, PATHS, body).await.status
}

async fn read(ui: &Instance, browser: &mut Browser) -> Value {
    browser.send(ui, Method::GET, PATHS, None).await.body
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn starts_a_workspace_with_the_instances_list(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let body = read(&ui, &mut owner).await;

    let instance = default_sensitive_paths();
    assert_eq!(body, json!({"paths": instance, "instancePaths": instance}));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_an_admin_remove_every_path(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, _, mut admin) = team(&ui, "admin").await;

    let status = set(&ui, &mut admin, &[]).await;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(read(&ui, &mut admin).await["paths"], json!([]));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_no_member_change_them(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, _, mut member) = team(&ui, "member").await;

    let status = set(&ui, &mut member, &[]).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hides_them_from_a_stranger(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let (_, mut stranger) = ui.account("eve@acme.example").await;

    let status = set(&ui, &mut stranger, &[]).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_list_too_long_to_match_quickly(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let status = set(&ui, &mut owner, &["a"; 101]).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_no_api_token_change_them(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let mut script = Browser::script(&ui.token(&mut owner).await);

    let status = set(&ui, &mut script, &[]).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_glob_that_would_guard_nothing(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;

    let status = set(&ui, &mut owner, &["infra/"]).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}
