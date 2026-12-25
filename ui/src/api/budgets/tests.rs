use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::api::profiles::tests::{budget, defaults};
use crate::api::providers::tests::{api_key, instance, passing, provider};
use crate::api::workspaces::tests::{team, workspace};

const BUDGETS: &str = "/api/v1/workspaces/acme/budgets";
const PROFILES: &str = "/api/v1/workspaces/acme/profiles";

fn small() -> Value {
    json!({"name": "small", "perTicketUsd": 3, "perDayUsd": 20})
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn shows_a_viewer_every_budget_with_what_picks_it(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let (mut owner, _, mut viewer) = team(&ui, "viewer").await;
    let id = budget(&ui, &mut owner, small()).await;
    budget(&ui, &mut owner, json!({"name": "daily", "perDayUsd": 5})).await;
    let provider = provider(&ui, &mut owner, api_key()).await;
    defaults(&ui, &mut owner, &provider, "claude-opus-5-5", Some(&id)).await;
    for name in ["fast", "careful"] {
        let body = json!({"name": name, "budgetId": id});
        owner.send(&ui, Method::POST, PROFILES, Some(body)).await;
    }

    let answer = viewer.send(&ui, Method::GET, BUDGETS, None).await;

    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    assert_eq!(answer.body["total"], 2);
    let [daily, small] = [0, 1].map(|i| &answer.body["items"][i]);
    assert_eq!(daily["name"], "daily");
    assert_eq!(daily["perTicketUsd"], Value::Null);
    assert_eq!(daily["usedByDefaults"], false);
    assert_eq!(small["perTicketUsd"], 3.0);
    assert_eq!(small["perDayUsd"], 20.0);
    assert_eq!(small["usedByDefaults"], true);
    assert_eq!(small["profileNames"], json!(["careful", "fast"]));
    assert_eq!(small["spentToday"]["usd"], 0.0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_budgets_from_a_member_s_changes(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let (_, _, mut member) = team(&ui, "member").await;

    let answer = member.send(&ui, Method::POST, BUDGETS, Some(small())).await;

    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_budget_with_no_amount_or_a_negative_one(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let refused = [
        json!({"name": "small"}),
        json!({"name": "small", "perTicketUsd": -1}),
        json!({"name": "small", "perTicketUsd": 1, "perDayUsd": -0.5}),
        json!({"name": " ", "perTicketUsd": 1}),
        json!({"name": "small", "unit": "tokens", "perTicketUsd": 1}),
    ];

    for body in refused {
        let answer = owner
            .send(&ui, Method::POST, BUDGETS, Some(body.clone()))
            .await;

        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn drops_the_amount_a_replacement_leaves_out(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = budget(&ui, &mut owner, small()).await;

    let answer = owner
        .send(
            &ui,
            Method::PUT,
            &format!("{BUDGETS}/{id}"),
            Some(json!({"name": "tiny", "perTicketUsd": 1.5})),
        )
        .await;

    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.body);
    assert_eq!(answer.body["name"], "tiny");
    assert_eq!(answer.body["perTicketUsd"], 1.5);
    assert_eq!(answer.body["perDayUsd"], Value::Null);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn names_what_picks_a_budget_it_refuses_to_delete(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    let id = budget(&ui, &mut owner, small()).await;
    let body = json!({"name": "fast", "budgetId": id});
    owner.send(&ui, Method::POST, PROFILES, Some(body)).await;

    let answer = owner
        .send(&ui, Method::DELETE, &format!("{BUDGETS}/{id}"), None)
        .await;

    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(answer.body["type"], "budget-in-use");
    assert_eq!(answer.body["detail"], "fast");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hides_a_budget_of_another_workspace(pool: PgPool) {
    let ui = instance(pool, passing()).await;
    let mut owner = ui.root().await;
    workspace(&ui, &mut owner, "acme").await;
    workspace(&ui, &mut owner, "globex").await;
    let id = budget(&ui, &mut owner, small()).await;

    let answer = owner
        .send(
            &ui,
            Method::GET,
            &format!("/api/v1/workspaces/globex/budgets/{id}"),
            None,
        )
        .await;

    assert_eq!(answer.status, StatusCode::NOT_FOUND);
}
