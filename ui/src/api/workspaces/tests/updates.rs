//! An open update stream follows the membership, role and repositories as they change.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use jiff::Timestamp;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_stream::StreamExt as _;

use super::{SHOP, attach, detach, team};
use crate::api::tests::{agent_says, runner_store, write_transcript};
use crate::auth::tests::Instance;
use crate::index::LoggedEvent;
use crate::testing::{about, event};

const BLOG: &str = "github.com%3Aacme%2Fblog";

struct Stream(axum::body::BodyDataStream);

impl Stream {
    /// The next message's name and data, or `None` once the stream ended.
    async fn next(&mut self) -> Option<(String, Value)> {
        let mut text = String::new();
        while !text.contains("\n\n") {
            let chunk = tokio::time::timeout(Duration::from_secs(10), self.0.next())
                .await
                .expect("no message nor end within the time limit")?
                .unwrap();
            text.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        let field = |name: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(&format!("{name}:")))
                .map(|v| v.trim().to_owned())
        };
        let data = field("data").map_or(Value::Null, |d| serde_json::from_str(&d).unwrap());
        Some((field("event").unwrap_or_default(), data))
    }
}

/// Opens `browser`'s update stream on `acme` and waits for it to pass a first event, so that
/// whatever changes next happens while it waits for more.
async fn following(ui: &Instance, browser: &crate::auth::tests::Browser) -> Stream {
    let (status, body) = browser.stream(ui, "/api/v1/workspaces/acme/updates").await;
    assert_eq!(status, StatusCode::OK);
    let mut stream = Stream(body);
    ingest(ui, vec![questions("e0", "acme/shop")]);
    let (_, data) = stream.next().await.unwrap();
    assert_eq!(data["id"], "e0");
    stream
}

fn ingest(ui: &Instance, events: Vec<LoggedEvent>) {
    ui.state().ingest(events, Timestamp::now());
}

fn questions(id: &str, repository: &str) -> LoggedEvent {
    event(
        id,
        "questions.posted",
        &Timestamp::now().to_string(),
        &about(
            repository,
            1,
            &json!({"runId": "r1", "questions": ["Which currency?"]}),
        ),
    )
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn ends_the_update_stream_of_a_member_removed_meanwhile(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, bob, member) = team(&ui, "member").await;
    attach(&ui, &mut owner, "acme", SHOP).await;
    let (status, body) = member.stream(&ui, "/api/v1/workspaces/acme/updates").await;
    assert_eq!(status, StatusCode::OK);
    let mut stream = Stream(body);
    let removed = owner
        .send(
            &ui,
            Method::DELETE,
            &format!("/api/v1/workspaces/acme/members/{bob}"),
            None,
        )
        .await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);

    ingest(&ui, vec![questions("e1", "acme/shop")]);

    assert_eq!(stream.next().await, None);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn withholds_from_an_open_stream_what_agents_wrote_once_its_member_is_a_viewer(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, bob, member) = team(&ui, "member").await;
    attach(&ui, &mut owner, "acme", SHOP).await;
    let (_, body) = member.stream(&ui, "/api/v1/workspaces/acme/updates").await;
    let mut stream = Stream(body);
    let changed = owner
        .send(
            &ui,
            Method::PUT,
            &format!("/api/v1/workspaces/acme/members/{bob}"),
            Some(json!({"role": "viewer"})),
        )
        .await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT);

    ingest(&ui, vec![questions("e1", "acme/shop")]);

    let (kind, data) = stream.next().await.unwrap();
    assert_eq!(kind, "event");
    assert_eq!(data["data"].get("questions"), None, "{data}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn cuts_a_slow_reader_off_a_transcript_once_it_is_a_viewer(pool: PgPool) {
    const STEPS: usize = 60;
    let ui = Instance::new(pool.clone()).await;
    let (mut owner, bob, member) = team(&ui, "member").await;
    attach(&ui, &mut owner, "acme", SHOP).await;
    let now = Timestamp::now().to_string();
    let run = json!({"runId": "r1", "role": "author", "model": "claude-opus-5-5"});
    let started = event("e0", "run.started", &now, &about("acme/shop", 1, &run));
    ingest(&ui, vec![started]);
    let uri = "/api/v1/workspaces/acme/updates?runId=r1";
    let (status, body) = member.stream(&ui, uri).await;
    assert_eq!(status, StatusCode::OK);
    let mut stream = Stream(body);
    let store = runner_store(&pool, "r1", "s-1").await;
    let mut end = 0;
    for _ in 0..STEPS {
        end = write_transcript(&store, "r1", "s-1", end, &[agent_says("step")]).await;
    }
    let (kind, _) = stream.next().await.unwrap();
    assert_eq!(kind, "transcript");
    let role = Some(json!({"role": "viewer"}));
    let member = format!("/api/v1/workspaces/acme/members/{bob}");
    let changed = owner.send(&ui, Method::PUT, &member, role).await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT);
    ingest(&ui, vec![questions("e1", "acme/shop")]);

    let mut steps = 1;
    while stream.next().await.unwrap().0 == "transcript" {
        steps += 1;
    }

    assert!(steps < STEPS, "the viewer read all {steps} steps");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn sends_an_open_stream_nothing_of_a_repository_detached_meanwhile(pool: PgPool) {
    let ui = Instance::new(pool).await;
    let (mut owner, _, _) = team(&ui, "member").await;
    attach(&ui, &mut owner, "acme", SHOP).await;
    attach(&ui, &mut owner, "acme", BLOG).await;
    let (_, body) = owner.stream(&ui, "/api/v1/workspaces/acme/updates").await;
    let mut stream = Stream(body);
    detach(&ui, &mut owner, "acme", SHOP).await;

    ingest(
        &ui,
        vec![questions("e1", "acme/shop"), questions("e2", "acme/blog")],
    );

    let (_, data) = stream.next().await.unwrap();
    assert_eq!(data["id"], "e2", "{data}");
}
