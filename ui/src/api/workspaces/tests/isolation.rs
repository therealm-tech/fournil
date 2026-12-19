//! What one workspace reads of the repositories another holds, or of its own outside its stays:
//! nothing.

use axum::http::{Method, StatusCode};
use domain::repo::RepoRef;
use domain::ticket::{Milestone, TicketState};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{SHOP, attach, detach, workspace};
use crate::auth::tests::{Browser, Instance};
use crate::forge::ForgeSnapshot;
use crate::index::{Gained, LoggedEvent};
use crate::testing::{about, event, milestone_stuck, release_pull_request_opened};

const BLOG: &str = "github%3Aacme%2Fblog";

fn shop() -> RepoRef {
    RepoRef::new("github", "acme/shop")
}

fn ingest(ui: &Instance, events: Vec<LoggedEvent>) {
    ui.state().ingest(
        Gained {
            restarted: false,
            events,
        },
        Timestamp::now(),
    );
}

fn forge(ui: &Instance, change: impl FnOnce(&mut ForgeSnapshot)) {
    change(&mut ui.state().forge_lock().write().unwrap());
}

/// The super admin's browser, owner of `acme`, which holds `acme/shop` from now on, and of
/// `empty`, which holds nothing.
async fn two_workspaces(ui: &Instance) -> Browser {
    let mut owner = ui.root().await;
    workspace(ui, &mut owner, "acme").await;
    workspace(ui, &mut owner, "empty").await;
    attach(ui, &mut owner, "acme", SHOP).await;
    owner
}

/// The super admin's browser, owner of `acme`, which held `acme/shop` for a few milliseconds,
/// and a moment inside that stay.
async fn former_holder(ui: &Instance) -> (Browser, Timestamp) {
    let mut owner = ui.root().await;
    workspace(ui, &mut owner, "acme").await;
    attach(ui, &mut owner, "acme", SHOP).await;
    let inside = Timestamp::now();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    detach(ui, &mut owner, "acme", SHOP).await;
    (owner, inside)
}

fn later() -> String {
    (Timestamp::now() + SignedDuration::from_hours(1)).to_string()
}

fn moved(id: &str, to: &str, time: &str) -> LoggedEvent {
    event(
        id,
        "ticket.moved",
        time,
        &about(
            "acme/shop",
            1,
            &json!({"runId": null, "version": 1, "from": "running", "trigger": "questions", "to": to}),
        ),
    )
}

fn questions(id: &str, time: &str) -> LoggedEvent {
    event(
        id,
        "questions.posted",
        time,
        &about(
            "acme/shop",
            1,
            &json!({"runId": "r1", "questions": ["Which currency?"]}),
        ),
    )
}

fn tracked(state: TicketState) -> impl FnOnce(&mut ForgeSnapshot) {
    move |forge| forge.set_tracked(&shop(), vec![crate::forge::tests::issue(1, "t", state)])
}

async fn get(ui: &Instance, browser: &mut Browser, uri: &str) -> (StatusCode, Value) {
    let answer = browser.send(ui, Method::GET, uri, None).await;
    (answer.status, answer.body)
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_no_release_of_a_repository_it_never_held(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = two_workspaces(&ui).await;
    let now = Timestamp::now().to_string();
    ingest(
        &ui,
        vec![
            release_pull_request_opened("e1", "1.2.0", 7, &json!({"source": "releaser"}), &now),
            milestone_stuck("e2", "1.2.0", "closed unmerged", &now),
        ],
    );
    forge(&ui, |forge| {
        forge.set_milestones(shop(), vec![closed("1.3.0")]);
        forge.set_releases_read(shop());
    });

    let (_, page) = get(&ui, &mut owner, "/api/v1/workspaces/empty/releases").await;

    assert_eq!(page["total"], 0, "{page}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_no_release_step_from_before_it_attached(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = two_workspaces(&ui).await;
    ingest(
        &ui,
        vec![release_pull_request_opened(
            "e1",
            "1.2.0",
            7,
            &json!({"source": "releaser"}),
            "2026-12-13T10:00:00Z",
        )],
    );

    let (_, page) = get(&ui, &mut owner, "/api/v1/workspaces/acme/releases").await;

    assert_eq!(page["total"], 0, "{page}");
}

fn closed(title: &str) -> Milestone {
    Milestone {
        id: 3,
        title: title.into(),
        open: false,
        open_issues: 0,
        closed_issues: 2,
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_no_milestone_of_a_repository_it_never_held(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = two_workspaces(&ui).await;
    forge(&ui, |forge| {
        forge.set_milestones(shop(), vec![closed("1.2.0")]);
    });

    let (status, _) = get(
        &ui,
        &mut owner,
        "/api/v1/workspaces/empty/projects/shop/milestones",
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_no_project_it_never_held_a_repository_of(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = two_workspaces(&ui).await;

    let (_, page) = get(&ui, &mut owner, "/api/v1/workspaces/empty/projects").await;

    assert_eq!(page["total"], 0, "{page}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn counts_only_the_repositories_of_a_project_it_holds(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = two_workspaces(&ui).await;

    let (_, page) = get(&ui, &mut owner, "/api/v1/workspaces/acme/projects").await;

    assert_eq!(
        page["items"],
        json!([{
            "name": "shop",
            "repositories": 1,
            "budgets": page["items"][0]["budgets"],
            "defaultModels": false,
        }])
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_no_read_of_a_message_by_a_run_of_another_workspace(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let mut owner = two_workspaces(&ui).await;
    attach(&ui, &mut owner, "empty", BLOG).await;
    let now = Timestamp::now().to_string();
    ingest(
        &ui,
        vec![
            event(
                "e1",
                "message.posted",
                &now,
                &about(
                    "acme/shop",
                    1,
                    &json!({"project": "shop", "runId": "r1", "role": "author", "text": "VAT is 20%"}),
                ),
            ),
            event(
                "e2",
                "message.read",
                &now,
                &about(
                    "acme/blog",
                    4,
                    &json!({"project": "shop", "runId": "r9", "role": "author", "messageIds": ["e1"]}),
                ),
            ),
        ],
    );

    let (_, page) = get(&ui, &mut owner, "/api/v1/workspaces/acme/messages").await;

    assert_eq!(page["items"][0]["reads"], json!([]), "{page}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_to_a_former_holder_no_ticket_that_moved_only_after_it_left(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _) = former_holder(&ui).await;
    ingest(&ui, vec![moved("e1", "waiting-user", &later())]);
    forge(&ui, tracked(TicketState::WaitingUser));

    let (_, page) = get(&ui, &mut owner, "/api/v1/workspaces/acme/tickets").await;

    assert_eq!(page["total"], 0, "{page}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_from_a_former_holder_the_questions_posted_after_it_left(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, inside) = former_holder(&ui).await;
    ingest(
        &ui,
        vec![
            moved("e1", "waiting-user", &inside.to_string()),
            questions("e2", &later()),
        ],
    );
    forge(&ui, tracked(TicketState::WaitingUser));

    let (_, page) = get(&ui, &mut owner, "/api/v1/workspaces/acme/tickets").await;

    assert_eq!(
        page["items"][0]["attention"]["questions"],
        json!([]),
        "{page}"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn shows_a_former_holder_the_state_its_stay_ended_on(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, inside) = former_holder(&ui).await;
    ingest(&ui, vec![moved("e1", "waiting-user", &inside.to_string())]);
    forge(&ui, tracked(TicketState::Running));

    let (_, page) = get(&ui, &mut owner, "/api/v1/workspaces/acme/tickets").await;

    assert_eq!(page["items"][0]["state"], "waiting-user", "{page}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_from_a_new_holder_the_questions_posted_before_it_came(pool: PgPool) {
    let ui = Instance::new(pool).await;
    ingest(
        &ui,
        vec![
            moved("e1", "waiting-user", "2026-12-13T10:00:00Z"),
            questions("e2", "2026-12-13T10:00:01Z"),
        ],
    );
    forge(&ui, tracked(TicketState::WaitingUser));
    let mut owner = two_workspaces(&ui).await;

    let (_, page) = get(&ui, &mut owner, "/api/v1/workspaces/acme/tickets").await;

    let attention = &page["items"][0]["attention"];
    assert_eq!(attention["reason"], "questions", "{page}");
    assert_eq!(attention["questions"], json!([]));
}
