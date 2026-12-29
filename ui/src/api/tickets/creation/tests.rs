use axum::http::Method;
use domain::config::Component;
use domain::ticket::IssueNumber;
use serde_json::{Value, json};
use sqlx::PgPool;
use store_postgres::testing::{as_component, connection_to};
use store_postgres::ticket_requests::TicketRequests;
use store_postgres::workspaces::Workspaces;
use uuid::Uuid;

use super::*;
use crate::api::workspaces::tests::{SHOP, attach, team};
use crate::auth::tests::{Answer, Browser, Instance};

const TICKETS: &str = "/api/v1/workspaces/acme/tickets";
const BILLING: &str = "github.com%3Aacme%2Fbilling";

fn cart() -> Value {
    json!({
        "repositoryId": "github.com:acme/shop",
        "title": "Add a cart",
        "description": "Users keep items for later.",
        "acceptanceCriteria": ["an item added stays in the cart"],
        "dependsOn": [],
    })
}

/// `cart` with `field` set to `value`.
fn cart_with(field: &str, value: Value) -> Value {
    let mut cart = cart();
    cart[field] = value;
    cart
}

async fn ask(ui: &Instance, browser: &mut Browser, body: Value) -> Answer {
    browser.send(ui, Method::POST, TICKETS, Some(body)).await
}

/// What `body` answers once a publisher ended its request with `opening`, and the ticket that
/// publisher was asked for.
async fn answered(
    ui: &Instance,
    browser: &mut Browser,
    body: Value,
    opening: Opening,
) -> (Answer, TicketDraft) {
    let publisher = TicketRequests::new(as_component(&ui.pool, Component::Publisher).await);
    let publishing = async {
        loop {
            if let Some(claimed) = publisher.claim().await.unwrap() {
                publisher.finish(claimed.id, &opening).await.unwrap();
                break claimed.draft;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::join!(ask(ui, browser, body), publishing)
}

/// The owner of `acme`, which manages the shop, and an account that joined it as a `role`.
async fn shop(ui: &Instance, role: &str) -> (Browser, Browser) {
    let (mut owner, _, member) = team(ui, role).await;
    attach(ui, &mut owner, "acme", SHOP).await;
    (owner, member)
}

async fn acme(ui: &Instance) -> Uuid {
    let workspaces = Workspaces::new(ui.pool.clone());
    workspaces.by_slug("acme").await.unwrap().unwrap().id
}

/// A script with a token of `browser`'s account for `acme`.
async fn script(ui: &Instance, browser: &mut Browser, creates_tickets: bool) -> Browser {
    let body = json!({
        "name": "agent",
        "expiresInDays": 1,
        "workspaceId": acme(ui).await,
        "createsTickets": creates_tickets,
    });
    let created = browser
        .send(ui, Method::POST, "/api/v1/tokens", Some(body))
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    Browser::script(created.body["token"].as_str().unwrap())
}

fn opened(issue: u64) -> Opening {
    Opening::Opened {
        issue: IssueNumber(issue),
    }
}

async fn assert_nothing_asked(ui: &Instance) {
    let asked: i64 = sqlx::query_scalar("SELECT count(*) FROM ticket_requests")
        .fetch_one(&ui.pool)
        .await
        .unwrap();
    assert_eq!(asked, 0, "a publisher was asked for the ticket");
}

async fn assert_refused(ui: &Instance, answer: &Answer, status: StatusCode, kind: &str, why: &str) {
    assert_eq!(answer.status, status, "{:?}", answer.body);
    assert_eq!(answer.body["type"], kind);
    let said = answer.body.to_string();
    assert!(said.contains(why), "{said}");
    assert_nothing_asked(ui).await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn opens_a_ticket_for_a_member(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut member) = shop(&ui, "member").await;

    let (answer, asked) = answered(&ui, &mut member, cart(), opened(12)).await;

    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    assert_eq!(
        answer.body,
        json!({
            "id": "github.com:acme/shop#12",
            "repositoryId": "github.com:acme/shop",
            "issue": 12,
            "url": "https://github.com/acme/shop/issues/12",
        })
    );
    assert_eq!(asked.title, "Add a cart");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn opens_a_ticket_for_a_token_that_creates_tickets(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut member) = shop(&ui, "member").await;
    let mut script = script(&ui, &mut member, true).await;

    let (answer, _) = answered(&ui, &mut script, cart(), opened(12)).await;

    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_token_that_only_reads(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _) = shop(&ui, "member").await;
    let mut script = script(&ui, &mut owner, false).await;

    let answer = ask(&ui, &mut script, cart()).await;

    assert_refused(&ui, &answer, StatusCode::FORBIDDEN, "token-reads-only", "").await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_viewer_and_their_token(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut viewer) = shop(&ui, "viewer").await;
    let mut script = script(&ui, &mut viewer, true).await;

    let answers = [
        ask(&ui, &mut viewer, cart()).await,
        ask(&ui, &mut script, cart()).await,
    ];

    for answer in &answers {
        assert_refused(&ui, answer, StatusCode::FORBIDDEN, "forbidden", "").await;
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_repository_the_workspace_does_not_manage(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut member) = shop(&ui, "member").await;
    let context = "github.com:acme/docs".parse().unwrap();
    connection_to(&ui.pool, acme(&ui).await, &context).await;
    store_postgres::testing::attach(
        &ui.pool,
        acme(&ui).await,
        &context,
        Usage::Context,
        jiff::Timestamp::now(),
    )
    .await;

    for id in ["github.com:acme/other", "github.com:acme/docs", "shop"] {
        let answer = ask(&ui, &mut member, cart_with("repositoryId", json!(id))).await;

        let invalid = StatusCode::UNPROCESSABLE_ENTITY;
        assert_refused(&ui, &answer, invalid, "invalid", "repositoryId").await;
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_ticket_with_no_acceptance_criterion(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut member) = shop(&ui, "member").await;

    for criteria in [json!([]), json!([" "])] {
        let answer = ask(&ui, &mut member, cart_with("acceptanceCriteria", criteria)).await;

        let invalid = StatusCode::UNPROCESSABLE_ENTITY;
        assert_refused(&ui, &answer, invalid, "invalid", "acceptanceCriteria").await;
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn takes_the_line_ends_of_windows(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut member) = shop(&ui, "member").await;
    let body = cart_with("description", json!("Why.\r\nBecause."));

    let (answer, asked) = answered(&ui, &mut member, body, opened(12)).await;

    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    assert_eq!(asked.description, "Why.\nBecause.");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_dependency_written_in_the_description(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut member) = shop(&ui, "member").await;
    let body = cart_with("description", json!("Why.\nDepends-on: acme/other#1"));

    let answer = ask(&ui, &mut member, body).await;

    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    assert_refused(&ui, &answer, invalid, "invalid", "Depends-on").await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_dependency_that_shares_no_project(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, mut member) = shop(&ui, "member").await;
    attach(&ui, &mut owner, "acme", BILLING).await;
    let created = owner
        .send(
            &ui,
            Method::POST,
            "/api/v1/workspaces/acme/projects",
            Some(json!({"name": "Payments"})),
        )
        .await;
    let moved = owner
        .send(
            &ui,
            Method::PUT,
            &format!("/api/v1/workspaces/acme/repositories/{BILLING}/projects"),
            Some(json!({"projectIds": [created.body["id"]]})),
        )
        .await;
    assert_eq!(moved.status, StatusCode::NO_CONTENT, "{:?}", moved.body);

    for id in ["github.com:acme/billing#3", "github.com:acme/other#1", "#3"] {
        let answer = ask(&ui, &mut member, cart_with("dependsOn", json!([id]))).await;

        let invalid = StatusCode::UNPROCESSABLE_ENTITY;
        assert_refused(&ui, &answer, invalid, "invalid", "dependsOn").await;
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn asks_for_each_dependency_of_a_shared_project_once(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, mut member) = shop(&ui, "member").await;
    attach(&ui, &mut owner, "acme", BILLING).await;
    let billing = "github.com:acme/billing#3";
    let body = cart_with("dependsOn", json!([billing, billing]));

    let (_, asked) = answered(&ui, &mut member, body, opened(12)).await;

    assert_eq!(asked.depends_on, [billing.parse().unwrap()]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn says_why_the_publisher_opened_nothing(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut member) = shop(&ui, "member").await;
    let dependency: TicketId = "github.com:acme/shop#3".parse().unwrap();
    let missing = Opening::MissingDependency {
        dependency: dependency.clone(),
    };
    let cases = [
        (missing, 422, "invalid", "does not exist"),
        (
            Opening::ClosedDependency { dependency },
            422,
            "invalid",
            "closed without a merge",
        ),
        (Opening::Denied, 409, "forge-refused", ""),
        (Opening::Unavailable, 502, "forge-unavailable", ""),
        (Opening::Unconfirmed, 504, "ticket-unconfirmed", ""),
    ];

    for (opening, status, kind, why) in cases {
        let (answer, _) = answered(&ui, &mut member, cart(), opening).await;

        assert_eq!(answer.status.as_u16(), status, "{:?}", answer.body);
        assert_eq!(answer.body["type"], kind);
        assert!(answer.body.to_string().contains(why), "{:?}", answer.body);
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn opens_nothing_for_a_page_of_another_site(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, member) = shop(&ui, "member").await;

    let answer = ask(&ui, &mut member.lured(), cart()).await;

    assert_refused(&ui, &answer, StatusCode::FORBIDDEN, "cross-site", "").await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn has_an_account_that_opened_too_many_tickets_wait(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (_, mut member) = shop(&ui, "member").await;
    for issue in 1..=u64::from(crate::auth::limiter::TICKETS_PER_ACCOUNT) {
        let (answer, _) = answered(&ui, &mut member, cart(), opened(issue)).await;
        assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.body);
    }

    let answer = ask(&ui, &mut member, cart()).await;

    assert!(answer.headers.contains_key("retry-after"));
    let limited = StatusCode::TOO_MANY_REQUESTS;
    assert_refused(&ui, &answer, limited, "too-many-tickets", "").await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hides_the_workspace_from_the_token_of_another(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _) = shop(&ui, "member").await;
    let mut other = script(&ui, &mut owner, true).await;
    let labs = json!({"slug": "labs", "name": "Labs"});
    let created = owner
        .send(&ui, Method::POST, "/api/v1/workspaces", Some(labs))
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let elsewhere = "/api/v1/workspaces/labs/tickets";

    let answer = other.send(&ui, Method::POST, elsewhere, Some(cart())).await;

    assert_eq!(answer.status, StatusCode::NOT_FOUND, "{:?}", answer.body);
    assert_nothing_asked(&ui).await;
}
