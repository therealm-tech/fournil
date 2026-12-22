use axum::http::{Method, StatusCode};
use domain::connection::{CheckFailure, ConnectionKind, CredentialFacts, MockConnectionCheck};
use serde_json::{Value, json};
use sqlx::PgPool;
use store_postgres::credentials::OpeningKey;

use crate::api::workspaces::tests::{team, workspace};
use crate::auth::tests::{Answer, Browser, Instance, MODEL_HOST};
use crate::models::{MockProviderCheck, Models};

const CONNECTIONS: &str = "/api/v1/workspaces/acme/forge-connections";
const TOKEN: &str = "glpat-secret";

fn gitlab_url() -> String {
    format!("https://{MODEL_HOST}/gitlab")
}

/// A UI with a credentials key, whose forge checks `check` answers.
async fn instance(pool: PgPool, check: MockConnectionCheck) -> Instance {
    let key = OpeningKey::generate().sealing_key().clone();
    let models = Models::mocked(Some(key), MockProviderCheck::new(), Vec::new()).with_forges(check);
    Instance::with_models(pool, models).await
}

fn facts(expires_at: Option<jiff::Timestamp>) -> CredentialFacts {
    CredentialFacts {
        account: "project_7_bot".to_owned(),
        scopes: vec!["api".to_owned()],
        expires_at,
    }
}

/// A check that accepts every token, as often as asked, saying it expires at `expires_at`.
fn accepting(expires_at: Option<jiff::Timestamp>) -> MockConnectionCheck {
    let mut check = MockConnectionCheck::new();
    check.expect_check().returning(move |_, _, _| {
        let facts = facts(expires_at);
        Box::pin(async move { Ok(facts) })
    });
    check
}

fn failing(failure: CheckFailure) -> MockConnectionCheck {
    let mut check = MockConnectionCheck::new();
    check.expect_check().returning(move |_, _, _| {
        let failure = failure.clone();
        Box::pin(async move { Err(failure) })
    });
    check
}

fn gitlab() -> Value {
    json!({"name": "GitLab", "kind": "gitlabToken", "url": gitlab_url(), "credential": TOKEN})
}

async fn create(ui: &Instance, browser: &mut Browser, body: Value) -> Answer {
    browser
        .send(ui, Method::POST, CONNECTIONS, Some(body))
        .await
}

/// The id of the connection `body` creates in `acme`.
async fn connection(ui: &Instance, owner: &mut Browser, body: Value) -> String {
    let answer = create(ui, owner, body).await;
    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    answer.body["id"].as_str().unwrap().to_owned()
}

/// The UI, its owner, and their workspace `acme`.
async fn owner_of_acme(ui: &Instance) -> Browser {
    let mut owner = ui.root().await;
    workspace(ui, &mut owner, "acme").await;
    owner
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn asks_the_instance_about_a_gitlab_token_before_storing_it(pool: PgPool) {
    let mut check = MockConnectionCheck::new();
    check
        .expect_check()
        .withf(|kind, url, token| {
            *kind == ConnectionKind::GitlabToken && url == gitlab_url() && token.expose() == TOKEN
        })
        .times(1)
        .returning(|_, _, _| Box::pin(async { Ok(facts(None)) }));
    let ui = instance(pool, check).await;
    let mut owner = owner_of_acme(&ui).await;

    let answer = create(&ui, &mut owner, gitlab()).await;

    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    assert_eq!(
        (
            &answer.body["account"],
            &answer.body["scopes"],
            &answer.body["url"]
        ),
        (
            &json!("project_7_bot"),
            &json!(["api"]),
            &json!(gitlab_url())
        )
    );
    assert!(
        !answer.body.to_string().contains(TOKEN),
        "{:?}",
        answer.body
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_a_github_token_github_com_as_its_forge(pool: PgPool) {
    let ui = instance(pool, accepting(None)).await;
    let mut owner = owner_of_acme(&ui).await;

    let answer = create(
        &ui,
        &mut owner,
        json!({"name": "GitHub", "kind": "githubToken", "credential": "github_pat_x"}),
    )
    .await;

    assert_eq!(
        answer.body["url"], "https://github.com",
        "{:?}",
        answer.body
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn never_shows_a_stored_token(pool: PgPool) {
    let ui = instance(pool, accepting(None)).await;
    let mut owner = owner_of_acme(&ui).await;
    let id = connection(&ui, &mut owner, gitlab()).await;

    let list = owner.send(&ui, Method::GET, CONNECTIONS, None).await;
    let one = owner
        .send(&ui, Method::GET, &format!("{CONNECTIONS}/{id}"), None)
        .await;

    assert_eq!(list.body["total"], 1);
    for body in [list.body, one.body] {
        assert!(!body.to_string().contains(TOKEN), "{body:?}");
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn saves_nothing_the_forge_refuses(pool: PgPool) {
    let refused = CheckFailure::Refused("this token lacks the `api` scope".to_owned());
    let ui = instance(pool, failing(refused)).await;
    let mut owner = owner_of_acme(&ui).await;

    let answer = create(&ui, &mut owner, gitlab()).await;

    let list = owner.send(&ui, Method::GET, CONNECTIONS, None).await;
    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer.body["detail"]
            .as_str()
            .is_some_and(|d| d.contains("credential") && d.contains("`api`")),
        "{:?}",
        answer.body
    );
    assert_eq!(list.body["total"], 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_bad_gateway_when_the_forge_does_not_answer(pool: PgPool) {
    let unreachable = CheckFailure::Unreachable("GitLab answered 503".to_owned());
    let ui = instance(pool, failing(unreachable)).await;
    let mut owner = owner_of_acme(&ui).await;

    let answer = create(&ui, &mut owner, gitlab()).await;

    assert_eq!(
        (answer.status, &answer.body["type"]),
        (StatusCode::BAD_GATEWAY, &json!("forge-unavailable"))
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn calls_no_gitlab_instance_the_operator_does_not_allow(pool: PgPool) {
    let mut check = MockConnectionCheck::new();
    check.expect_check().never();
    let ui = instance(pool, check).await;
    let mut owner = owner_of_acme(&ui).await;

    let answer = create(
        &ui,
        &mut owner,
        json!({
            "name": "GitLab", "kind": "gitlabToken",
            "url": "https://gitlab.internal.example", "credential": TOKEN,
        }),
    )
    .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer.body["detail"]
            .as_str()
            .is_some_and(|d| d.contains("url")),
        "{:?}",
        answer.body
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_an_instance_for_a_github_token(pool: PgPool) {
    let mut check = MockConnectionCheck::new();
    check.expect_check().never();
    let ui = instance(pool, check).await;
    let mut owner = owner_of_acme(&ui).await;

    let answer = create(
        &ui,
        &mut owner,
        json!({
            "name": "GitHub", "kind": "githubToken",
            "url": gitlab_url(), "credential": "github_pat_x",
        }),
    )
    .await;

    assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_connections_from_a_member(pool: PgPool) {
    let ui = instance(pool, accepting(None)).await;
    let (_, _, mut member) = team(&ui, "member").await;

    let answer = member.send(&ui, Method::GET, CONNECTIONS, None).await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hides_a_connection_from_another_workspace(pool: PgPool) {
    let ui = instance(pool, accepting(None)).await;
    let mut owner = owner_of_acme(&ui).await;
    let id = connection(&ui, &mut owner, gitlab()).await;
    workspace(&ui, &mut owner, "globex").await;

    let answer = owner
        .send(
            &ui,
            Method::GET,
            &format!("/api/v1/workspaces/globex/forge-connections/{id}"),
            None,
        )
        .await;

    assert_eq!(answer.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn says_the_expiry_is_within_3_days(pool: PgPool) {
    let soon = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(48);
    let ui = instance(pool, accepting(Some(soon))).await;
    let mut owner = owner_of_acme(&ui).await;

    let answer = create(&ui, &mut owner, gitlab()).await;

    assert_eq!(answer.body["expiresWithinDays"], 3, "{:?}", answer.body);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn takes_a_renewed_token_with_its_new_expiry(pool: PgPool) {
    let later: jiff::Timestamp = "2030-01-01T00:00:00Z".parse().unwrap();
    let mut check = MockConnectionCheck::new();
    check
        .expect_check()
        .withf(|_, _, token| token.expose() == TOKEN)
        .returning(|_, _, _| Box::pin(async { Ok(facts(None)) }));
    check
        .expect_check()
        .withf(|_, _, token| token.expose() == "glpat-renewed")
        .times(1)
        .returning(move |_, _, _| Box::pin(async move { Ok(facts(Some(later))) }));
    let ui = instance(pool, check).await;
    let mut owner = owner_of_acme(&ui).await;
    let id = connection(&ui, &mut owner, gitlab()).await;

    let answer = owner
        .send(
            &ui,
            Method::PATCH,
            &format!("{CONNECTIONS}/{id}"),
            Some(json!({"credential": "glpat-renewed"})),
        )
        .await;

    assert_eq!(
        answer.body["expiresAt"], "2030-01-01T00:00:00Z",
        "{:?}",
        answer.body
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn renames_a_connection_without_asking_the_forge(pool: PgPool) {
    let mut check = MockConnectionCheck::new();
    check
        .expect_check()
        .times(1)
        .returning(|_, _, _| Box::pin(async { Ok(facts(None)) }));
    let ui = instance(pool, check).await;
    let mut owner = owner_of_acme(&ui).await;
    let id = connection(&ui, &mut owner, gitlab()).await;

    let answer = owner
        .send(
            &ui,
            Method::PATCH,
            &format!("{CONNECTIONS}/{id}"),
            Some(json!({"name": "Corp GitLab"})),
        )
        .await;

    assert_eq!(answer.body["name"], "Corp GitLab", "{:?}", answer.body);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn deletes_a_connection_with_its_token(pool: PgPool) {
    let ui = instance(pool, accepting(None)).await;
    let mut owner = owner_of_acme(&ui).await;
    let id = connection(&ui, &mut owner, gitlab()).await;

    let answer = owner
        .send(&ui, Method::DELETE, &format!("{CONNECTIONS}/{id}"), None)
        .await;

    let list = owner.send(&ui, Method::GET, CONNECTIONS, None).await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(list.body["total"], 0);
}
