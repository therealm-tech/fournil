use axum::http::{Method, StatusCode};
use jiff::Timestamp;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::api::workspaces::tests::{SHOP, attach, team, workspace};
use crate::auth::tests::{Browser, Instance};
use crate::testing::{about, event};

const ACME: &str = "/api/v1/workspaces/acme";

async fn projects(ui: &Instance, browser: &mut Browser) -> Vec<Value> {
    let answer = browser
        .send(ui, Method::GET, &format!("{ACME}/projects"), None)
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    answer.body["items"].as_array().unwrap().clone()
}

/// The id of a new project of `acme`.
async fn create(ui: &Instance, admin: &mut Browser, name: &str) -> String {
    let body = json!({"name": name});
    let answer = admin
        .send(ui, Method::POST, &format!("{ACME}/projects"), Some(body))
        .await;
    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    answer.body["id"].as_str().unwrap().to_owned()
}

/// What putting the shop in `projects` answers.
async fn assign(ui: &Instance, admin: &mut Browser, projects: &[&str]) -> (StatusCode, Value) {
    let uri = format!("{ACME}/repositories/{SHOP}/projects");
    let body = json!({"projectIds": projects});
    let answer = admin.send(ui, Method::PUT, &uri, Some(body)).await;
    (answer.status, answer.body)
}

/// The owner of `acme`, which manages the shop, with the ids of its default project and of the
/// project `Payments`.
async fn two_projects(ui: &Instance) -> (Browser, String, String) {
    let mut owner = ui.root().await;
    workspace(ui, &mut owner, "acme").await;
    attach(ui, &mut owner, "acme", SHOP).await;
    let default = projects(ui, &mut owner).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let payments = create(ui, &mut owner, "Payments").await;
    (owner, default, payments)
}

async fn run_on_the_shop(ui: &Instance) {
    sqlx::query(
        "INSERT INTO runs (run_id, workspace_id, quota_holder, forge, repository_path, issue, recipient, \
         announcement, cause, claimed_at, runner_id, renewed_at) \
         SELECT 'r1', id, id, 'github.com', 'acme/shop', 1, '', '{}', '{}', now(), gen_random_uuid(), now() \
         FROM workspaces",
    )
    .execute(&ui.pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_a_repository_in_both_its_projects(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, default, payments) = two_projects(&ui).await;

    let (status, body) = assign(&ui, &mut owner, &[&default, &payments]).await;

    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    for project in [&default, &payments] {
        let uri = format!("{ACME}/repositories?projectId={project}");
        let page = owner.send(&ui, Method::GET, &uri, None).await.body;
        assert_eq!(
            page["items"][0]["projectIds"],
            json!([default, payments]),
            "{page}"
        );
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn says_which_repository_keeps_a_project(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, payments) = two_projects(&ui).await;
    assign(&ui, &mut owner, &[&payments]).await;
    run_on_the_shop(&ui).await;

    let uri = format!("{ACME}/projects/{payments}");
    let answer = owner.send(&ui, Method::DELETE, &uri, None).await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "run-in-progress");
    assert_eq!(answer.body["detail"], "acme/shop");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_take_a_repository_out_of_a_project_during_its_run(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, payments) = two_projects(&ui).await;
    run_on_the_shop(&ui).await;

    let (status, body) = assign(&ui, &mut owner, &[&payments]).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["type"], "run-in-progress");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_project_the_workspace_does_not_have(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, _) = two_projects(&ui).await;

    let (status, body) = assign(&ui, &mut owner, &["0193c1e0-0000-7000-8000-00000000a0a0"]).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn moves_the_default_project_before_the_former_one_goes(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, default, payments) = two_projects(&ui).await;
    let former = format!("{ACME}/projects/{default}");
    let kept = owner.send(&ui, Method::DELETE, &former, None).await;
    let uri = format!("{ACME}/default-project");
    let body = json!({"projectId": payments});
    owner.send(&ui, Method::PUT, &uri, Some(body)).await;

    let deleted = owner.send(&ui, Method::DELETE, &former, None).await;

    assert_eq!(kept.body["type"], "default-project");
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{:?}", deleted.body);
    let left = projects(&ui, &mut owner).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["repositories"], 1);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn renames_a_project_to_no_name_another_has(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, default, _) = two_projects(&ui).await;
    let uri = format!("{ACME}/projects/{default}");

    let body = json!({"name": "payments"});
    let answer = owner.send(&ui, Method::PUT, &uri, Some(body)).await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "name-taken");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_projects_from_a_member_s_changes(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, mut member) = team(&ui, "member").await;
    attach(&ui, &mut owner, "acme", SHOP).await;
    let id = projects(&ui, &mut member).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    for (method, path, body) in [
        (Method::POST, "projects".to_owned(), json!({"name": "x"})),
        (Method::PUT, format!("projects/{id}"), json!({"name": "x"})),
        (Method::DELETE, format!("projects/{id}"), Value::Null),
        (
            Method::PUT,
            "default-project".to_owned(),
            json!({"projectId": id}),
        ),
        (
            Method::PUT,
            format!("repositories/{SHOP}/projects"),
            json!({"projectIds": [id]}),
        ),
    ] {
        let uri = format!("{ACME}/{path}");
        let body = (!body.is_null()).then_some(body);
        let answer = member.send(&ui, method.clone(), &uri, body).await;

        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_the_messages_shared_in_a_project(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, default, payments) = two_projects(&ui).await;
    let data =
        json!({"projects": [default], "runId": "r1", "role": "author", "text": "VAT is 20%"});
    let now = Timestamp::now();
    let message = event(
        "e1",
        "message.posted",
        &now.to_string(),
        &about("acme/shop", 1, &data),
    );
    ui.state().ingest(vec![message], now);

    let mut totals = Vec::new();
    for project in [&default, &payments] {
        let uri = format!("{ACME}/messages?projectId={project}");
        totals.push(owner.send(&ui, Method::GET, &uri, None).await.body["total"].clone());
    }

    assert_eq!(totals, [1, 0]);
}

/// A new project, each change to `project` of `workspace`, and to the projects of the shop.
fn changes(workspace: &str, project: &str) -> [(Method, String, Option<Value>); 5] {
    let at = |path: &str| format!("/api/v1/workspaces/{workspace}/{path}");
    [
        (
            Method::POST,
            at("projects"),
            Some(json!({"name": "Another"})),
        ),
        (
            Method::PUT,
            at(&format!("projects/{project}")),
            Some(json!({"name": "Taken over"})),
        ),
        (Method::DELETE, at(&format!("projects/{project}")), None),
        (
            Method::PUT,
            at("default-project"),
            Some(json!({"projectId": project})),
        ),
        (
            Method::PUT,
            at(&format!("repositories/{SHOP}/projects")),
            Some(json!({"projectIds": [project]})),
        ),
    ]
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_neither_a_viewer_nor_a_token_change_projects(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, mut viewer) = team(&ui, "viewer").await;
    attach(&ui, &mut owner, "acme", SHOP).await;
    let payments = create(&ui, &mut owner, "Payments").await;
    let mut script = Browser::script(&ui.token(&mut owner).await);

    let mut answers = Vec::new();
    for browser in [&mut viewer, &mut script] {
        for (method, uri, body) in changes("acme", &payments) {
            answers.push(browser.send(&ui, method, &uri, body).await.status);
        }
    }

    assert_eq!(answers, [StatusCode::FORBIDDEN; 10]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn changes_no_project_of_another_workspace(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, payments) = two_projects(&ui).await;
    let before = projects(&ui, &mut owner).await;
    let (_, mut stranger) = ui.account("eve@globex.example").await;
    workspace(&ui, &mut stranger, "globex").await;

    for (method, uri, body) in changes("globex", &payments) {
        stranger.send(&ui, method, &uri, body).await;
    }

    assert_eq!(projects(&ui, &mut owner).await, before);
}
