use std::collections::BTreeSet;

use artifact_store_local::LocalArtifactStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::forge::PullRequestState;
use domain::repo::{ForgeId, RepoRef};
use domain::ticket::{DependencyStatus, Milestone, TicketState};
use serde_json::{Value, json};
use tokio_stream::StreamExt;
use tower::ServiceExt;

use super::router;
use crate::AuthMode;
use crate::access::{Gate, Viewer};
use crate::forge::ForgeSnapshot;
use crate::forge::tests::{issue, pull_request, ticket};
use crate::index::{Gained, LoggedEvent};
use crate::state::AppState;
use crate::testing::{
    about, config, event, milestone_stuck, release_published, release_pull_request_opened,
    releaser_ended, run_ended, run_started, unpriced_run_ended,
};

const NOW: &str = "2026-12-13T12:00:00Z";
const LOOPBACK_HOST: &str = "127.0.0.1:8080";

/// A UI over a state directory of its own, its log holding `events`.
struct Fixture {
    dir: tempfile::TempDir,
    state: AppState,
}

impl Fixture {
    fn new(events: Vec<LoggedEvent>) -> Self {
        Self::seen_by(Gate::Open, events)
    }

    fn seen_by(gate: Gate, events: Vec<LoggedEvent>) -> Self {
        Self::under(AuthMode::None, gate, events)
    }

    fn under(auth: AuthMode, gate: Gate, events: Vec<LoggedEvent>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let artifacts = LocalArtifactStore::new(dir.path().join("artifacts")).unwrap();
        let state = AppState::new(
            config(dir.path()),
            auth,
            gate,
            artifacts,
            tokio_util::sync::CancellationToken::new(),
        );
        let fixture = Self { dir, state };
        fixture.append(events);
        fixture
    }

    fn forge(self, change: impl FnOnce(&mut ForgeSnapshot)) -> Self {
        change(&mut self.state.forge_lock().write().unwrap());
        self
    }

    fn append(&self, events: Vec<LoggedEvent>) {
        self.state.ingest(
            Gained {
                restarted: false,
                events,
            },
            NOW.parse().unwrap(),
        );
    }

    async fn get(&self, uri: &str) -> (StatusCode, Option<String>, Value) {
        self.get_at(Some(LOOPBACK_HOST), uri).await
    }

    /// Reads `uri` with `host` as the `Host` header, or with none.
    async fn get_at(&self, host: Option<&str>, uri: &str) -> (StatusCode, Option<String>, Value) {
        let mut request = Request::get(uri);
        if let Some(host) = host {
            request = request.header("host", host);
        }
        let response = router(self.state.clone())
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let content_type = response
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, content_type, body)
    }

    async fn body(&self, uri: &str) -> Value {
        self.get(uri).await.2
    }

    /// Opens the update stream, with `last_event_id` when given.
    async fn updates(&self, uri: &str, last_event_id: Option<&str>) -> Updates {
        let mut request = Request::get(uri).header("host", LOOPBACK_HOST);
        if let Some(id) = last_event_id {
            request = request.header("last-event-id", id);
        }
        let response = router(self.state.clone())
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        Updates(response.into_body().into_data_stream())
    }
}

struct Updates(axum::body::BodyDataStream);

impl Updates {
    /// The next message of the stream: its name, its id, and its data.
    async fn next(&mut self) -> (String, Option<String>, Value) {
        let mut text = String::new();
        while !text.contains("\n\n") {
            let chunk = tokio::time::timeout(std::time::Duration::from_secs(20), self.0.next())
                .await
                .expect("no message within the time limit")
                .unwrap()
                .unwrap();
            text.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        let field = |name: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(&format!("{name}:")))
                .map(|v| v.trim().to_owned())
        };
        let data = field("data").map_or(Value::Null, |d| serde_json::from_str(&d).unwrap());
        (field("event").unwrap_or_default(), field("id"), data)
    }
}

fn ids(page: &Value, field: &str) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i[field].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn only(repositories: &[&str]) -> Gate {
    Gate::As(Viewer::only(
        BTreeSet::from([ForgeId("github".into())]),
        repositories
            .iter()
            .map(|p| RepoRef::new("github", p))
            .collect(),
        BTreeSet::from([ForgeId("github".into())]),
    ))
}

fn tracked(issues: Vec<domain::ticket::Issue>) -> impl FnOnce(&mut ForgeSnapshot) {
    move |forge| forge.set_tracked(&RepoRef::new("github", "acme/shop"), issues)
}

fn moved(id: &str, issue: u64, to: Option<&str>, trigger: &str, time: &str) -> LoggedEvent {
    event(
        id,
        "ticket.moved",
        time,
        &about(
            "acme/shop",
            issue,
            &json!({"runId": null, "version": 1, "from": "running", "trigger": trigger, "to": to}),
        ),
    )
}

fn posted(id: &str, issue: u64, text: &str) -> LoggedEvent {
    event(
        id,
        "message.posted",
        "2026-12-13T10:00:00Z",
        &about(
            "acme/shop",
            issue,
            &json!({"project": "shop", "runId": "r1", "role": "author", "milestone": "1.2.0", "text": text}),
        ),
    )
}

fn read_by(id: &str, repository: &str, issue: u64, run: &str, messages: &[&str]) -> LoggedEvent {
    event(
        id,
        "message.read",
        "2026-12-13T10:05:00Z",
        &about(
            repository,
            issue,
            &json!({"project": "shop", "runId": run, "role": "author", "messageIds": messages}),
        ),
    )
}

fn milestone(id: u64, title: &str, open: bool) -> Milestone {
    Milestone {
        id,
        title: title.into(),
        open,
        open_issues: u32::from(open),
        closed_issues: 2,
    }
}

async fn save_manifest(ui: &Fixture, run: &str, session: Option<&str>, mirrors: &[&str]) {
    save_manifest_at(ui, run, session, mirrors, "2026-12-13T10:00:00Z").await;
}

async fn save_manifest_at(
    ui: &Fixture,
    run: &str,
    session: Option<&str>,
    mirrors: &[&str],
    started_at: &str,
) {
    let mirrors: Vec<RepoRef> = mirrors.iter().map(|p| RepoRef::new("github", p)).collect();
    let mut manifest = crate::testing::manifest(run, session, &mirrors);
    manifest.started_at = started_at.parse().unwrap();
    ui.state.artifacts().save_manifest(&manifest).await.unwrap();
}

fn write_transcript(ui: &Fixture, run: &str, session: &str, lines: &[Value]) -> std::path::PathBuf {
    let dir = ui
        .dir
        .path()
        .join(format!("artifacts/runs/{run}/engine/projects/-workspace"));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{session}.jsonl"));
    let text: String = lines.iter().map(|l| l.to_string() + "\n").collect();
    std::fs::write(&path, text).unwrap();
    path
}

fn agent_says(text: &str) -> Value {
    json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})
}

#[tokio::test]
async fn documents_every_resource_under_the_versioned_prefix() {
    let ui = Fixture::new(Vec::new());

    let document = ui.body("/openapi.json").await;

    let mut paths: Vec<_> = document["paths"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    paths.sort();
    assert_eq!(
        paths,
        [
            "/api/v1/costs",
            "/api/v1/events",
            "/api/v1/messages",
            "/api/v1/projects",
            "/api/v1/projects/{projectName}",
            "/api/v1/projects/{projectName}/milestones",
            "/api/v1/projects/{projectName}/milestones/{milestoneTitle}",
            "/api/v1/releases",
            "/api/v1/repositories",
            "/api/v1/repositories/{repositoryId}",
            "/api/v1/runs",
            "/api/v1/runs/{runId}",
            "/api/v1/runs/{runId}/transcript",
            "/api/v1/session",
            "/api/v1/tickets",
            "/api/v1/tickets/{ticketId}",
            "/api/v1/tokens",
            "/api/v1/updates",
        ]
    );
}

#[tokio::test]
async fn tags_every_operation() {
    let ui = Fixture::new(Vec::new());

    let document = ui.body("/openapi.json").await;

    for (path, item) in document["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            assert!(
                operation["tags"].as_array().is_some_and(|t| !t.is_empty()),
                "{method} {path} has no tag"
            );
        }
    }
}

#[tokio::test]
async fn documents_the_update_stream_as_server_sent_events() {
    let ui = Fixture::new(Vec::new());

    let document = ui.body("/openapi.json").await;

    let content = &document["paths"]["/api/v1/updates"]["get"]["responses"]["200"]["content"];
    assert!(content.get("text/event-stream").is_some(), "{content}");
}

#[tokio::test]
async fn refuses_a_page_larger_than_the_maximum() {
    let ui = Fixture::new(Vec::new());

    let (status, _, body) = ui.get("/api/v1/runs?perPage=1000").await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["type"], "invalid");
}

#[tokio::test]
async fn takes_a_percent_encoded_repository_id_as_one_segment() {
    let ui = Fixture::new(Vec::new());

    let (status, _, body) = ui.get("/api/v1/repositories/github%3Aacme%2Fshop").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["path"], "acme/shop");
}

#[tokio::test]
async fn serves_the_reference_page() {
    let ui = Fixture::new(Vec::new());

    let (status, _, _) = ui.get("/docs").await;

    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn tells_a_caller_without_login_that_everything_shows() {
    let ui = Fixture::new(Vec::new());

    let session = ui.body("/api/v1/session").await;

    assert_eq!(session["auth"], "none");
    assert_eq!(session["forges"][0]["url"], "https://github.com");
}

#[tokio::test]
async fn lists_the_projects_with_the_operators_budgets() {
    let ui = Fixture::new(Vec::new());

    let page = ui.body("/api/v1/projects").await;

    assert_eq!(ids(&page, "name"), ["shop", "blog"]);
    assert_eq!(page["items"][0]["repositories"], 2);
    assert_eq!(
        page["items"][0]["budgets"],
        json!({"unit": "usd", "perTicket": {"usd": 10.0}, "attempts": 3, "daily": null, "perMilestone": {"usd": 50.0}})
    );
}

#[tokio::test]
async fn shows_the_cost_of_a_run_with_no_price_as_none_beside_its_tokens() {
    let ui = Fixture::new(vec![unpriced_run_ended(
        "e1",
        "r1",
        1,
        42_000,
        "2026-12-13T10:10:00Z",
    )]);

    let run = ui.body("/api/v1/runs/r1").await;

    assert_eq!(
        run["cost"],
        json!({"usd": null, "tokens": 42_000, "unpricedRuns": 1, "complete": true})
    );
}

#[tokio::test]
async fn adds_up_the_dollars_of_the_priced_runs_and_the_tokens_of_all_apart() {
    let ui = Fixture::new(vec![
        run_ended("e1", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
        unpriced_run_ended("e2", "r2", 1, 42_000, "2026-12-13T10:20:00Z"),
    ])
    .forge(tracked(vec![issue(1, "t", TicketState::Ci)]));

    let ticket = ui.body("/api/v1/tickets/github%3Aacme%2Fshop%231").await;

    assert_eq!(
        ticket["cost"],
        json!({"usd": 1.0, "tokens": 42_000, "unpricedRuns": 1, "complete": true})
    );
    assert_eq!(ticket["budget"], json!({"usd": 10.0}));
}

#[tokio::test]
async fn hides_a_project_none_of_whose_repositories_the_caller_reads() {
    let ui = Fixture::seen_by(only(&["acme/shop"]), Vec::new());

    let page = ui.body("/api/v1/projects").await;

    assert_eq!(ids(&page, "name"), ["shop"]);
    assert_eq!(page["items"][0]["repositories"], 1);
}

#[tokio::test]
async fn lists_the_repositories_by_path_with_their_active_runs() {
    let ui = Fixture::new(vec![run_started(
        "e1",
        "r1",
        1,
        "author",
        "2026-12-13T10:00:00Z",
    )]);

    let page = ui.body("/api/v1/repositories").await;

    assert_eq!(
        ids(&page, "id"),
        [
            "github:acme/billing",
            "github:acme/blog",
            "github:acme/shop"
        ]
    );
    assert_eq!(page["items"][2]["activeRuns"], 1);
    assert_eq!(page["items"][2]["url"], "https://github.com/acme/shop");
}

#[tokio::test]
async fn answers_not_found_for_a_repository_the_caller_cannot_read() {
    let ui = Fixture::seen_by(only(&["acme/billing"]), Vec::new());

    let (status, _, _) = ui.get("/api/v1/repositories/github%3Aacme%2Fshop").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shows_a_tracked_ticket_with_its_title_and_label_from_the_forge() {
    let ui = Fixture::new(Vec::new()).forge(tracked(vec![issue(
        1,
        "Add a --json flag",
        TicketState::Review,
    )]));

    let page = ui.body("/api/v1/tickets").await;

    let ticket = &page["items"][0];
    assert_eq!(ticket["id"], "github:acme/shop#1");
    assert_eq!(ticket["title"], "Add a --json flag");
    assert_eq!(ticket["state"], "review");
    assert_eq!(ticket["url"], "https://github.com/acme/shop/issues/1");
}

#[tokio::test]
async fn shows_a_ticket_of_the_log_merged_since_with_no_title() {
    let ui = Fixture::new(vec![moved(
        "e1",
        4,
        None,
        "issue_closed",
        "2026-12-13T10:00:00Z",
    )])
    .forge(|forge| forge.set_status(ticket(4), DependencyStatus::Merged));

    let page = ui.body("/api/v1/tickets").await;

    let ticket = &page["items"][0];
    assert_eq!(ticket["state"], "merged");
    assert_eq!(ticket["title"], Value::Null);
    assert_eq!(ticket["since"], "2026-12-13T10:00:00Z");
}

#[tokio::test]
async fn keeps_the_tickets_in_the_states_asked_for() {
    let ui = Fixture::new(Vec::new()).forge(tracked(vec![
        issue(1, "one", TicketState::Review),
        issue(2, "two", TicketState::Running),
    ]));

    let page = ui.body("/api/v1/tickets?state=running,ci").await;

    assert_eq!(ids(&page, "id"), ["github:acme/shop#2"]);
}

#[tokio::test]
async fn refuses_a_ticket_state_that_does_not_exist() {
    let ui = Fixture::new(Vec::new());

    let (status, _, _) = ui.get("/api/v1/tickets?state=sleeping").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn puts_the_latest_ticket_to_change_state_first() {
    let ui = Fixture::new(vec![
        moved(
            "e1",
            1,
            Some("running"),
            "slot_free",
            "2026-12-13T10:00:00Z",
        ),
        moved(
            "e2",
            2,
            Some("running"),
            "slot_free",
            "2026-12-13T11:00:00Z",
        ),
    ])
    .forge(tracked(vec![
        issue(1, "one", TicketState::Running),
        issue(2, "two", TicketState::Running),
    ]));

    let page = ui.body("/api/v1/tickets").await;

    assert_eq!(
        ids(&page, "id"),
        ["github:acme/shop#2", "github:acme/shop#1"]
    );
}

#[tokio::test]
async fn shows_the_questions_of_a_ticket_waiting_on_its_author() {
    let ui = Fixture::new(vec![event(
        "e1",
        "questions.posted",
        "2026-12-13T10:00:00Z",
        &about(
            "acme/shop",
            1,
            &json!({"runId": "r1", "questions": ["Which currency?"]}),
        ),
    )])
    .forge(tracked(vec![issue(1, "t", TicketState::WaitingUser)]));

    let page = ui.body("/api/v1/tickets?attention=true").await;

    let attention = &page["items"][0]["attention"];
    assert_eq!(attention["reason"], "questions");
    assert_eq!(attention["questions"], json!(["Which currency?"]));
}

#[tokio::test]
async fn shows_a_tickets_pull_request_and_its_ci_from_the_forge() {
    let ui = Fixture::new(Vec::new())
        .forge(tracked(vec![issue(1, "t", TicketState::Ci)]))
        .forge(|forge| {
            forge.set_pull_request(ticket(1), Some(pull_request(1, PullRequestState::Open)));
        });

    let ticket = ui.body("/api/v1/tickets/github%3Aacme%2Fshop%231").await;

    assert_eq!(ticket["pullRequest"]["number"], 71);
    assert_eq!(ticket["pullRequest"]["ci"], "green");
    assert_eq!(ticket["readyBy"], "ada");
}

#[tokio::test]
async fn counts_a_tickets_attempts_and_what_they_spent() {
    let ui = Fixture::new(vec![
        run_ended("e1", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
        run_ended("e2", "r2", 1, "finished", 0.5, "2026-12-13T10:20:00Z"),
    ])
    .forge(tracked(vec![issue(1, "t", TicketState::Ci)]));

    let ticket = ui.body("/api/v1/tickets/github%3Aacme%2Fshop%231").await;

    assert_eq!(ticket["attempts"], json!({"used": 2, "limit": 3}));
    assert_eq!(
        ticket["cost"],
        json!({"usd": 1.5, "tokens": 0, "unpricedRuns": 0, "complete": true})
    );
}

#[tokio::test]
async fn answers_not_found_for_a_ticket_no_one_saw() {
    let ui = Fixture::new(Vec::new());

    let (status, _, _) = ui.get("/api/v1/tickets/github%3Aacme%2Fshop%2399").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn lists_the_runs_latest_started_first() {
    let ui = Fixture::new(vec![
        run_started("e1", "r1", 1, "spec_check", "2026-12-13T09:00:00Z"),
        run_started("e2", "r2", 1, "author", "2026-12-13T10:00:00Z"),
    ]);

    let page = ui.body("/api/v1/runs").await;

    assert_eq!(ids(&page, "id"), ["r2", "r1"]);
}

#[tokio::test]
async fn shows_a_releaser_run_with_its_version_and_no_ticket() {
    let ui = Fixture::new(vec![releaser_ended("e1", "r1", "1.2.0", 0.25)]);

    let page = ui.body("/api/v1/runs").await;

    let run = &page["items"][0];
    assert_eq!(run["role"], "releaser");
    assert_eq!(run["ticketId"], Value::Null);
    assert_eq!(run["releaseVersion"], "1.2.0");
}

#[tokio::test]
async fn shows_the_cost_of_a_running_run_as_partial() {
    let ui = Fixture::new(vec![run_started(
        "e1",
        "r1",
        1,
        "author",
        "2026-12-13T10:00:00Z",
    )]);

    let page = ui.body("/api/v1/runs?active=true").await;

    assert_eq!(
        page["items"][0]["cost"],
        json!({"usd": 0.0, "tokens": 0, "unpricedRuns": 0, "complete": false})
    );
    assert_eq!(page["items"][0]["end"], Value::Null);
}

#[tokio::test]
async fn reads_a_runs_session_from_its_manifest() {
    let ui = Fixture::new(vec![run_started(
        "e1",
        "r1",
        1,
        "author",
        "2026-12-13T10:00:00Z",
    )]);
    save_manifest(&ui, "r1", Some("s-1"), &[]).await;

    let run = ui.body("/api/v1/runs/r1").await;

    assert_eq!(run["session"], "s-1");
    assert_eq!(run["baseCommit"], "abc123");
}

#[tokio::test]
async fn reads_a_runs_transcript_from_its_engine_state() {
    let ui = Fixture::new(vec![run_started(
        "e1",
        "r1",
        1,
        "author",
        "2026-12-13T10:00:00Z",
    )]);
    save_manifest(&ui, "r1", Some("s-1"), &[]).await;
    write_transcript(
        &ui,
        "r1",
        "s-1",
        &[
            json!({"type": "user", "message": {"content": "Add a --json flag"}}),
            agent_says("Done."),
        ],
    );

    let page = ui.body("/api/v1/runs/r1/transcript").await;

    assert_eq!(page["total"], 2);
    assert_eq!(page["items"][1]["kind"], "agent");
    assert_eq!(page["items"][1]["text"], "Done.");
}

#[tokio::test]
async fn answers_an_empty_transcript_before_the_engine_names_its_session() {
    let ui = Fixture::new(vec![run_started(
        "e1",
        "r1",
        1,
        "author",
        "2026-12-13T10:00:00Z",
    )]);

    let page = ui.body("/api/v1/runs/r1/transcript").await;

    assert_eq!(page["total"], 0);
}

#[tokio::test]
async fn answers_not_found_for_the_transcript_of_a_run_the_caller_cannot_read() {
    let ui = Fixture::seen_by(
        only(&["acme/billing"]),
        vec![run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z")],
    );

    let (status, _, _) = ui.get("/api/v1/runs/r1/transcript").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sums_costs_per_day_newest_first() {
    let mut earlier = run_ended("e1", "r1", 1, "finished", 1.0, "2026-12-12T10:10:00Z");
    earlier.data["startedAt"] = json!("2026-12-12T10:00:00Z");
    let earlier = event("e1", "run.ended", "2026-12-12T10:10:00Z", &earlier.data);
    let ui = Fixture::new(vec![
        earlier,
        run_ended("e2", "r2", 1, "finished", 2.0, "2026-12-13T10:10:00Z"),
        run_ended("e3", "r3", 2, "finished", 0.5, "2026-12-13T10:20:00Z"),
    ]);

    let page = ui.body("/api/v1/costs?groupBy=day").await;

    assert_eq!(ids(&page, "key"), ["2026-12-13", "2026-12-12"]);
    assert_eq!(page["items"][0]["cost"]["usd"], 2.5);
    assert_eq!(page["items"][0]["runs"], 2);
}

#[tokio::test]
async fn sums_costs_per_ticket_most_expensive_first() {
    let ui = Fixture::new(vec![
        run_ended("e1", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
        run_ended("e2", "r2", 2, "finished", 2.0, "2026-12-13T10:20:00Z"),
    ]);

    let page = ui.body("/api/v1/costs?groupBy=ticket").await;

    assert_eq!(
        ids(&page, "key"),
        ["github:acme/shop#2", "github:acme/shop#1"]
    );
}

#[tokio::test]
async fn marks_a_cost_partial_when_one_of_its_runs_is_still_going() {
    let ui = Fixture::new(vec![
        run_ended("e1", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
        run_started("e2", "r2", 1, "author", "2026-12-13T11:00:00Z"),
    ])
    .forge(tracked(vec![issue(1, "t", TicketState::Running)]));

    let page = ui.body("/api/v1/costs?groupBy=milestone").await;

    assert_eq!(page["items"][0]["key"], "1.2.0");
    assert_eq!(
        page["items"][0]["cost"],
        json!({"usd": 1.0, "tokens": 0, "unpricedRuns": 0, "complete": false})
    );
}

#[tokio::test]
async fn lists_the_events_newest_first_those_of_unknown_types_included() {
    let ui = Fixture::new(vec![
        run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
        event(
            "e2",
            "thing.happened",
            "2026-12-13T10:05:00Z",
            &about("acme/shop", 1, &json!({"x": 1})),
        ),
    ]);

    let page = ui.body("/api/v1/events").await;

    assert_eq!(ids(&page, "id"), ["e2", "e1"]);
    assert_eq!(
        page["items"][0]["type"],
        "tech.therealm.fournil.thing.happened"
    );
    assert_eq!(page["items"][0]["data"]["x"], 1);
}

#[tokio::test]
async fn keeps_a_page_of_events_put_while_the_log_grows() {
    let ui = Fixture::new(vec![
        run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
        run_started("e2", "r2", 1, "author", "2026-12-13T10:01:00Z"),
        run_started("e3", "r3", 1, "author", "2026-12-13T10:02:00Z"),
    ]);
    ui.append(vec![run_started(
        "e4",
        "r4",
        1,
        "author",
        "2026-12-13T10:03:00Z",
    )]);

    let page = ui.body("/api/v1/events?untilId=e3&perPage=2&page=2").await;

    assert_eq!(ids(&page, "id"), ["e1"]);
    assert_eq!(page["total"], 3);
}

#[tokio::test]
async fn keeps_the_events_of_one_ticket() {
    let ui = Fixture::new(vec![
        run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
        run_started("e2", "r2", 2, "author", "2026-12-13T10:01:00Z"),
    ]);

    let page = ui
        .body("/api/v1/events?ticketId=github%3Aacme%2Fshop%232")
        .await;

    assert_eq!(ids(&page, "id"), ["e2"]);
}

#[tokio::test]
async fn hides_the_events_of_a_repository_the_caller_cannot_read() {
    let ui = Fixture::seen_by(
        only(&["acme/billing"]),
        vec![
            run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
            read_by("e2", "acme/billing", 4, "r2", &[]),
        ],
    );

    let page = ui.body("/api/v1/events").await;

    assert_eq!(ids(&page, "id"), ["e2"]);
}

#[tokio::test]
async fn refuses_an_anchor_that_is_no_event() {
    let ui = Fixture::new(Vec::new());

    let (status, _, _) = ui.get("/api/v1/events?untilId=nope").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn lists_the_messages_newest_first_with_the_runs_that_read_them() {
    let ui = Fixture::new(vec![
        posted("m1", 1, "currency is required"),
        posted("m2", 1, "amounts are in cents"),
        read_by("e3", "acme/billing", 2, "r2", &["m1"]),
    ]);

    let page = ui.body("/api/v1/messages").await;

    assert_eq!(ids(&page, "id"), ["m2", "m1"]);
    assert_eq!(page["items"][1]["reads"][0]["runId"], "r2");
}

#[tokio::test]
async fn finds_the_messages_a_ticket_received() {
    let ui = Fixture::new(vec![
        posted("m1", 1, "currency is required"),
        posted("m2", 1, "amounts are in cents"),
        read_by("e3", "acme/billing", 2, "r2", &["m1"]),
    ]);

    let page = ui
        .body("/api/v1/messages?ticketId=github%3Aacme%2Fbilling%232&direction=received")
        .await;

    assert_eq!(ids(&page, "id"), ["m1"]);
}

#[tokio::test]
async fn leaves_out_the_reads_of_a_repository_the_caller_cannot_read() {
    let ui = Fixture::seen_by(
        only(&["acme/shop"]),
        vec![
            run_started("e0", "r1", 1, "author", "2026-12-13T09:00:00Z"),
            posted("m1", 1, "currency is required"),
            read_by("e2", "acme/billing", 2, "r2", &["m1"]),
        ],
    );
    save_manifest(&ui, "r1", None, &["acme/shop"]).await;

    let page = ui.body("/api/v1/messages").await;

    assert_eq!(page["items"][0]["reads"], json!([]));
}

#[tokio::test]
async fn lists_a_projects_milestones_open_first_then_highest_version_first() {
    let ui = Fixture::new(Vec::new()).forge(|forge| {
        forge.set_milestones(
            RepoRef::new("github", "acme/shop"),
            vec![
                milestone(1, "1.0.0", false),
                milestone(2, "1.1.0", false),
                milestone(3, "1.2.0", true),
            ],
        );
    });

    let page = ui.body("/api/v1/projects/shop/milestones").await;

    assert_eq!(ids(&page, "title"), ["1.2.0", "1.1.0", "1.0.0"]);
    assert_eq!(
        page["items"][0]["repositories"][0]["url"],
        "https://github.com/acme/shop/milestone/3"
    );
}

#[tokio::test]
async fn sums_what_a_milestones_runs_spent_and_counts_its_tickets() {
    let ui = Fixture::new(vec![
        run_ended("e1", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
        run_ended("e2", "r2", 2, "finished", 2.0, "2026-12-13T10:20:00Z"),
        releaser_ended("e3", "r3", "1.2.0", 0.25),
    ])
    .forge(tracked(vec![issue(1, "one", TicketState::Review)]))
    .forge(|forge| {
        forge.set_milestones(
            RepoRef::new("github", "acme/shop"),
            vec![milestone(3, "1.2.0", true)],
        );
        forge.set_status(ticket(2), DependencyStatus::Merged);
    });

    let milestone = ui.body("/api/v1/projects/shop/milestones/1.2.0").await;

    assert_eq!(
        milestone["cost"],
        json!({"usd": 3.0, "tokens": 0, "unpricedRuns": 0, "complete": true})
    );
    assert_eq!(
        milestone["tickets"],
        json!({"open": 1, "merged": 1, "total": 2})
    );
}

#[tokio::test]
async fn streams_an_event_the_log_gains() {
    let ui = Fixture::new(vec![run_started(
        "e1",
        "r1",
        1,
        "author",
        "2026-12-13T10:00:00Z",
    )]);
    let mut updates = ui.updates("/api/v1/updates", None).await;
    ui.append(vec![run_started(
        "e2",
        "r2",
        1,
        "author",
        "2026-12-13T10:01:00Z",
    )]);

    let (name, id, data) = updates.next().await;

    assert_eq!(name, "event");
    assert_eq!(id.as_deref(), Some("e2."));
    assert_eq!(data["id"], "e2");
}

#[tokio::test]
async fn resumes_the_stream_after_the_last_event_a_client_saw() {
    let ui = Fixture::new(vec![
        run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
        run_started("e2", "r2", 1, "author", "2026-12-13T10:01:00Z"),
    ]);
    let mut updates = ui.updates("/api/v1/updates", Some("e1.")).await;

    let (_, _, data) = updates.next().await;

    assert_eq!(data["id"], "e2");
}

#[tokio::test(start_paused = true)]
async fn sends_a_heartbeat_when_nothing_happens() {
    let ui = Fixture::new(Vec::new());
    let mut updates = ui.updates("/api/v1/updates", None).await;

    let (name, id, data) = updates.next().await;

    assert_eq!(name, "heartbeat");
    assert_eq!(id, None);
    assert_eq!(data["indexedAt"], NOW);
}

#[tokio::test]
async fn streams_the_steps_a_running_session_adds_to_its_transcript() {
    let ui = Fixture::new(vec![run_started(
        "e1",
        "r1",
        1,
        "author",
        "2026-12-13T10:00:00Z",
    )]);
    save_manifest(&ui, "r1", Some("s-1"), &[]).await;
    let path = write_transcript(&ui, "r1", "s-1", &[agent_says("Reading the CLI.")]);
    let mut updates = ui.updates("/api/v1/updates?runId=r1", None).await;
    std::fs::write(
        &path,
        format!(
            "{}\n{}\n",
            agent_says("Reading the CLI."),
            agent_says("Done.")
        ),
    )
    .unwrap();

    let (name, id, data) = updates.next().await;

    assert_eq!(name, "transcript");
    assert_eq!(id.as_deref(), Some("e1.2"));
    assert_eq!(data["runId"], "r1");
    assert_eq!(data["entry"]["text"], "Done.");
}

fn shop() -> RepoRef {
    RepoRef::new("github", "acme/shop")
}

fn billing() -> RepoRef {
    RepoRef::new("github", "acme/billing")
}

fn release_of(repo: RepoRef, version: &str) -> domain::release::Release {
    domain::release::Release {
        repo,
        version: version.parse().unwrap(),
    }
}

fn from_the_releaser() -> Value {
    json!({"source": "releaser"})
}

#[tokio::test]
async fn shows_the_release_pull_request_to_merge_with_the_note_its_body_holds_now() {
    let ui = Fixture::new(vec![release_pull_request_opened(
        "e1",
        "1.2.0",
        9,
        &from_the_releaser(),
        "2026-12-13T11:00:00Z",
    )])
    .forge(|forge| {
        forge.set_release_note(
            &release_of(shop(), "1.2.0"),
            Some("## Fixes\n\n- Edited by hand\n".into()),
        );
    });

    let page = ui.body("/api/v1/releases").await;

    let release = &page["items"][0];
    assert_eq!(release["state"], "awaiting_merge");
    assert_eq!(
        release["pullRequest"],
        json!({"number": 9, "url": "https://github.com/acme/shop/pull/9", "openedAt": "2026-12-13T11:00:00Z"})
    );
    assert_eq!(release["notes"], "## Fixes\n\n- Edited by hand\n");
    assert_eq!(release["noteSource"], "releaser");
}

#[tokio::test]
async fn says_why_the_note_lists_the_pull_requests_by_title() {
    let note =
        json!({"source": "titles", "reason": "the note cites #41, which is not in the release"});
    let ui = Fixture::new(vec![release_pull_request_opened(
        "e1",
        "1.2.0",
        9,
        &note,
        "2026-12-13T11:00:00Z",
    )]);

    let page = ui.body("/api/v1/releases").await;

    assert_eq!(page["items"][0]["noteSource"], "titles");
    assert_eq!(
        page["items"][0]["noteReason"],
        "the note cites #41, which is not in the release"
    );
}

#[tokio::test]
async fn shows_a_published_release_with_the_notes_the_forge_holds() {
    let ui = Fixture::new(vec![
        release_pull_request_opened(
            "e1",
            "1.1.0",
            8,
            &from_the_releaser(),
            "2026-12-13T10:00:00Z",
        ),
        release_published("e2", "1.1.0", "2026-12-13T10:30:00Z"),
    ])
    .forge(|forge| {
        forge.set_published(
            &release_of(shop(), "1.1.0"),
            domain::ports::forge::PublishedRelease {
                url: "https://github.com/acme/shop/releases/tag/v1.1.0".into(),
                notes: "## Features\n\n- Carts\n".into(),
                published_at: None,
            },
        );
    });

    let page = ui.body("/api/v1/releases").await;

    let release = &page["items"][0];
    assert_eq!(release["state"], "published");
    assert_eq!(release["notes"], "## Features\n\n- Carts\n");
    assert_eq!(release["publishedAt"], "2026-12-13T10:30:00Z");
}

#[tokio::test]
async fn counts_what_the_releaser_spent_apart_from_the_tickets_runs() {
    let ui = Fixture::new(vec![
        run_ended("e1", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
        releaser_ended("e2", "r2", "1.2.0", 0.25),
        release_pull_request_opened(
            "e3",
            "1.2.0",
            9,
            &from_the_releaser(),
            "2026-12-13T11:06:00Z",
        ),
    ]);

    let page = ui.body("/api/v1/releases").await;

    let release = &page["items"][0];
    assert_eq!(
        release["cost"],
        json!({"usd": 1.0, "tokens": 0, "unpricedRuns": 0, "complete": true})
    );
    assert_eq!(
        release["releaserCost"],
        json!({"usd": 0.25, "tokens": 0, "unpricedRuns": 0, "complete": true})
    );
    assert_eq!(release["releaserRunIds"], json!(["r2"]));
}

#[tokio::test]
async fn shows_a_closed_milestone_above_the_latest_release_as_being_prepared() {
    let ui = Fixture::new(vec![release_published(
        "e1",
        "1.1.0",
        "2026-12-13T10:00:00Z",
    )])
    .forge(|forge| {
        forge.set_milestones(
            shop(),
            vec![
                milestone(1, "1.0.0", false),
                milestone(2, "1.1.0", false),
                milestone(3, "1.2.0", false),
            ],
        );
        forge.set_releases_read(shop());
    });

    let page = ui.body("/api/v1/releases").await;

    assert_eq!(ids(&page, "version"), ["1.2.0", "1.1.0"]);
    assert_eq!(page["items"][0]["state"], "preparing");
}

#[tokio::test]
async fn shows_a_release_stuck_once_its_pull_request_closed_unmerged() {
    let ui = Fixture::new(vec![
        release_pull_request_opened(
            "e1",
            "1.2.0",
            9,
            &from_the_releaser(),
            "2026-12-13T10:00:00Z",
        ),
        milestone_stuck(
            "e2",
            "1.2.0",
            "the release pull request was closed unmerged",
            "2026-12-13T10:30:00Z",
        ),
    ]);

    let page = ui.body("/api/v1/releases").await;

    assert_eq!(page["items"][0]["state"], "stuck");
    assert_eq!(
        page["items"][0]["reason"],
        "the release pull request was closed unmerged"
    );
}

#[tokio::test]
async fn takes_no_report_on_an_open_milestone_for_a_release() {
    let ui = Fixture::new(vec![milestone_stuck(
        "e1",
        "1.3.0",
        "github:acme/shop#4 has waited on it since yesterday",
        "2026-12-13T10:00:00Z",
    )])
    .forge(|forge| forge.set_milestones(shop(), vec![milestone(4, "1.3.0", true)]));

    let page = ui.body("/api/v1/releases").await;

    assert_eq!(page["total"], 0);
}

#[tokio::test]
async fn keeps_the_releases_in_the_states_asked_for() {
    let ui = Fixture::new(vec![
        release_published("e1", "1.1.0", "2026-12-13T10:00:00Z"),
        release_pull_request_opened(
            "e2",
            "1.2.0",
            9,
            &from_the_releaser(),
            "2026-12-13T11:00:00Z",
        ),
    ]);

    let page = ui.body("/api/v1/releases?state=awaiting_merge").await;

    assert_eq!(ids(&page, "version"), ["1.2.0"]);
}

#[tokio::test]
async fn hides_the_releases_of_a_repository_the_caller_cannot_read() {
    let ui = Fixture::seen_by(
        only(&["acme/billing"]),
        vec![release_pull_request_opened(
            "e1",
            "1.2.0",
            9,
            &from_the_releaser(),
            "2026-12-13T11:00:00Z",
        )],
    );

    let page = ui.body("/api/v1/releases").await;

    assert_eq!(page["total"], 0);
}

fn complete(id: u64, title: &str) -> Milestone {
    Milestone {
        id,
        title: title.into(),
        open: true,
        open_issues: 0,
        closed_issues: 3,
    }
}

fn checks(milestone: &Value, repository: usize) -> Vec<(String, bool, Value)> {
    milestone["repositories"][repository]["nextRelease"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["check"].as_str().unwrap().to_owned(),
                c["passed"].as_bool().unwrap(),
                c["detail"].clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn lists_what_the_next_release_waits_on() {
    let ui = Fixture::new(Vec::new()).forge(|forge| {
        forge.set_milestones(shop(), vec![milestone(3, "1.2.0", true)]);
        forge.set_default_ci(shop(), domain::ports::forge::CiStatus::Red);
    });

    let milestone = ui.body("/api/v1/projects/shop/milestones/1.2.0").await;

    assert_eq!(
        milestone["repositories"][0]["nextRelease"]["autoRelease"],
        false
    );
    assert_eq!(
        checks(&milestone, 0),
        [
            ("closed_ticket".into(), true, json!("2 closed")),
            ("no_open_ticket".into(), false, json!("1 open")),
            ("default_branch_green".into(), false, json!("red")),
        ]
    );
}

#[tokio::test]
async fn counts_down_the_grace_delay_of_a_complete_milestone_fournil_closes_itself() {
    let found_complete = jiff::Timestamp::now() - jiff::SignedDuration::from_mins(20);
    let ui = Fixture::new(Vec::new()).forge(|forge| {
        forge.set_milestones(billing(), vec![complete(5, "1.2.0")]);
        forge.set_complete(&billing(), &complete(5, "1.2.0"), found_complete);
        forge.set_default_ci(billing(), domain::ports::forge::CiStatus::Green);
    });

    let milestone = ui.body("/api/v1/projects/shop/milestones/1.2.0").await;

    let grace = checks(&milestone, 0).pop().unwrap();
    assert_eq!(grace.0, "grace_elapsed");
    assert!(!grace.1);
    assert_eq!(grace.2, json!("40 min left"));
}

#[tokio::test]
async fn says_nothing_of_the_next_release_of_a_milestone_after_the_active_one() {
    let ui = Fixture::new(Vec::new()).forge(|forge| {
        forge.set_milestones(
            shop(),
            vec![milestone(3, "1.2.0", true), milestone(4, "1.3.0", true)],
        );
    });

    let milestone = ui.body("/api/v1/projects/shop/milestones/1.3.0").await;

    assert_eq!(milestone["repositories"][0]["nextRelease"], Value::Null);
}

#[tokio::test]
async fn answers_a_loopback_host_without_authentication() {
    let ui = Fixture::new(Vec::new());

    for host in ["localhost", "127.0.0.1", "[::1]", "LocalHost"] {
        let (status, _, _) = ui.get_at(Some(host), "/api/v1/session").await;

        assert_eq!(status, StatusCode::OK, "{host}");
    }
}

#[tokio::test]
async fn answers_a_loopback_host_with_a_port_without_authentication() {
    let ui = Fixture::new(Vec::new());

    for host in ["localhost:8080", "127.0.0.1:5173", "[::1]:8080"] {
        let (status, _, _) = ui.get_at(Some(host), "/api/v1/session").await;

        assert_eq!(status, StatusCode::OK, "{host}");
    }
}

#[tokio::test]
async fn refuses_another_host_without_authentication() {
    let ui = Fixture::new(Vec::new());

    for (host, uri) in [
        ("rebound.example", "/api/v1/session"),
        ("rebound.example:8080", "/api/v1/updates"),
        ("localhost.rebound.example", "/runs"),
        ("127.0.0.1.nip.io:8080", "/openapi.json"),
        ("localhost:", "/api/v1/runs"),
    ] {
        let (status, content_type, body) = ui.get_at(Some(host), uri).await;

        assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "{host} {uri}");
        assert_eq!(
            content_type.as_deref(),
            Some("application/problem+json"),
            "{host} {uri}"
        );
        assert_eq!(body["type"], "misdirected", "{host} {uri}");
    }
}

#[tokio::test]
async fn refuses_a_request_without_a_host_without_authentication() {
    let ui = Fixture::new(Vec::new());

    let (status, _, body) = ui.get_at(None, "/api/v1/session").await;

    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(body["type"], "misdirected");
}

#[tokio::test]
async fn leaves_the_host_unchecked_under_forge_logins() {
    let ui = Fixture::under(AuthMode::Forge, Gate::Open, Vec::new());

    let (status, _, _) = ui
        .get_at(Some("fournil.example.com"), "/api/v1/session")
        .await;

    assert_eq!(status, StatusCode::OK);
}

/// A UI whose every event and tracked issue is of `acme/shop`, seen by a caller who reads
/// only `acme/billing`.
fn shop_unreadable() -> Fixture {
    Fixture::seen_by(
        only(&["acme/billing"]),
        vec![
            run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
            run_ended("e2", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
            posted("e3", 1, "the cart total is computed server-side"),
            release_pull_request_opened(
                "e4",
                "1.2.0",
                9,
                &json!({"source": "releaser"}),
                "2026-12-13T11:00:00Z",
            ),
        ],
    )
    .forge(tracked(vec![issue(1, "Fix the cart", TicketState::Ready)]))
    .forge(|forge| forge.set_milestones(shop(), vec![milestone(3, "1.3.0", false)]))
}

#[tokio::test]
async fn leaves_an_unreadable_repository_out_of_every_list() {
    let ui = shop_unreadable();
    let lists = [
        "/api/v1/tickets",
        "/api/v1/runs",
        "/api/v1/messages",
        "/api/v1/events",
        "/api/v1/costs?groupBy=day",
        "/api/v1/projects/shop/milestones",
        "/api/v1/releases",
    ];

    for uri in lists {
        let (status, _, page) = ui.get(uri).await;

        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(page["total"], 0, "{uri}: {page}");
    }
}

#[tokio::test]
async fn answers_not_found_for_every_resource_of_an_unreadable_repository() {
    let ui = shop_unreadable();
    let resources = [
        "/api/v1/repositories/github%3Aacme%2Fshop",
        "/api/v1/tickets/github%3Aacme%2Fshop%231",
        "/api/v1/runs/r1",
        "/api/v1/runs/r1/transcript",
        "/api/v1/projects/shop/milestones/1.2.0",
    ];

    for uri in resources {
        let (status, _, _) = ui.get(uri).await;

        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn leaves_a_dependency_on_an_unreadable_repository_out_of_a_ticket() {
    let billing = RepoRef::new("github", "acme/billing");
    let mut invoice = issue(5, "Send the invoice", TicketState::Ready);
    invoice.ticket.repo = billing.clone();
    invoice.depends_on = vec![crate::forge::tests::ticket(1)];
    let ui = shop_unreadable().forge(|forge| forge.set_tracked(&billing, vec![invoice]));

    let ticket = ui.body("/api/v1/tickets/github%3Aacme%2Fbilling%235").await;

    assert_eq!(ticket["dependsOn"], json!([]), "{ticket}");
}

fn budget_exceeded(id: &str) -> LoggedEvent {
    event(
        id,
        "daily_budget.exceeded",
        "2026-12-13T11:00:00Z",
        &json!({"day": "2026-12-13", "spentUsd": 50.0, "limitUsd": 50.0}),
    )
}

#[tokio::test]
async fn hides_an_operator_wide_event_from_a_caller_who_reads_only_some_repositories() {
    let ui = shop_unreadable();
    ui.append(vec![budget_exceeded("e4")]);

    let page = ui.body("/api/v1/events").await;

    assert_eq!(page["total"], 0, "{page}");
}

#[tokio::test]
async fn shows_an_operator_wide_event_without_login() {
    let ui = Fixture::new(vec![budget_exceeded("e1")]);

    let page = ui.body("/api/v1/events").await;

    assert_eq!(ids(&page, "id"), ["e1"]);
}

#[tokio::test]
async fn refuses_an_anchor_on_an_unreadable_repository_as_if_it_were_no_event() {
    let ui = shop_unreadable();

    let (status, _, _) = ui.get("/api/v1/events?untilId=e1").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn ends_the_update_stream_once_its_viewer_must_be_authorized_again() {
    let viewer = Viewer::only(
        BTreeSet::from([ForgeId("github".into())]),
        BTreeSet::from([RepoRef::new("github", "acme/shop")]),
        BTreeSet::new(),
    )
    .until(jiff::Timestamp::now() + jiff::SignedDuration::from_millis(300));
    let ui = Fixture::seen_by(Gate::As(viewer), Vec::new());
    let response = router(ui.state.clone())
        .oneshot(
            Request::get("/api/v1/updates")
                .header("host", LOOPBACK_HOST)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();

    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while body.next().await.is_some() {}
    })
    .await;

    assert!(ended.is_ok(), "the stream outlived its viewer");
}

#[tokio::test]
async fn keeps_every_api_answer_out_of_caches() {
    let ui = Fixture::new(Vec::new());

    for uri in ["/api/v1/tickets", "/api/v1/tickets/nope", "/api/v1/updates"] {
        let response = router(ui.state.clone())
            .oneshot(
                Request::get(uri)
                    .header("host", LOOPBACK_HOST)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            response.headers()["cache-control"],
            "private, no-store",
            "{uri}"
        );
    }
}

/// A run on `acme/shop` whose agent also read `acme/specs`, its transcript written, seen by
/// a caller who reads `readable`.
async fn run_reading_specs(readable: &[&str]) -> Fixture {
    let ui = Fixture::seen_by(
        only(readable),
        vec![run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z")],
    );
    save_manifest(&ui, "r1", Some("s-1"), &["acme/shop", "acme/specs"]).await;
    write_transcript(&ui, "r1", "s-1", &[agent_says("The spec says cents.")]);
    ui
}

#[tokio::test]
async fn hides_the_transcript_of_a_run_that_read_a_repository_the_caller_cannot() {
    let ui = run_reading_specs(&["acme/shop"]).await;

    let (status, _, body) = ui.get("/api/v1/runs/r1/transcript").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!body.to_string().contains("specs"));
}

#[tokio::test]
async fn keeps_listing_a_run_whose_transcript_is_hidden() {
    let ui = run_reading_specs(&["acme/shop"]).await;

    let (status, _, _) = ui.get("/api/v1/runs/r1").await;

    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn shows_the_transcript_of_a_run_to_a_caller_who_reads_all_it_read() {
    let ui = run_reading_specs(&["acme/shop", "acme/specs"]).await;

    let page = ui.body("/api/v1/runs/r1/transcript").await;

    assert_eq!(page["items"][0]["text"], "The spec says cents.");
}

#[tokio::test]
async fn hides_the_transcript_of_a_run_whose_manifest_cannot_be_read() {
    let ui = Fixture::seen_by(
        only(&["acme/shop"]),
        vec![run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z")],
    );

    let (status, _, _) = ui.get("/api/v1/runs/r1/transcript").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn refuses_to_stream_the_transcript_of_a_run_that_read_a_repository_the_caller_cannot() {
    let ui = run_reading_specs(&["acme/shop"]).await;

    let (status, _, _) = ui.get("/api/v1/updates?runId=r1").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn streams_the_transcript_of_a_run_to_a_caller_who_reads_all_it_read() {
    let ui = run_reading_specs(&["acme/shop", "acme/specs"]).await;

    let mut updates = ui.updates("/api/v1/updates?runId=r1", Some("e1.0")).await;

    let (name, _, data) = updates.next().await;
    assert_eq!(name, "transcript");
    assert_eq!(data["entry"]["text"], "The spec says cents.");
}

/// A message `r1` posted on `acme/shop`, its agent having also read `acme/specs`, seen by a
/// caller who reads `acme/shop` only.
async fn message_of_a_run_reading_specs() -> Fixture {
    let ui = Fixture::seen_by(
        only(&["acme/shop"]),
        vec![
            run_started("e0", "r1", 1, "author", "2026-12-13T09:00:00Z"),
            posted("m1", 1, "the spec says cents"),
        ],
    );
    save_manifest(&ui, "r1", None, &["acme/shop", "acme/specs"]).await;
    ui
}

#[tokio::test]
async fn leaves_out_the_messages_of_a_run_that_read_a_repository_the_caller_cannot() {
    let ui = message_of_a_run_reading_specs().await;

    let page = ui.body("/api/v1/messages").await;

    assert_eq!(page["items"], json!([]));
}

#[tokio::test]
async fn leaves_out_the_messages_a_ticket_received_from_a_run_that_read_a_repository_the_caller_cannot()
 {
    let ui = message_of_a_run_reading_specs().await;
    ui.append(vec![read_by("e2", "acme/shop", 2, "r2", &["m1"])]);

    let page = ui
        .body("/api/v1/messages?ticketId=github%3Aacme%2Fshop%232&direction=received")
        .await;

    assert_eq!(page["items"], json!([]));
}

#[tokio::test]
async fn leaves_out_the_message_events_of_a_run_that_read_a_repository_the_caller_cannot() {
    let ui = message_of_a_run_reading_specs().await;

    let page = ui.body("/api/v1/events").await;

    assert_eq!(ids(&page, "id"), ["e0"]);
}

#[tokio::test]
async fn streams_no_message_of_a_run_that_read_a_repository_the_caller_cannot() {
    let ui = message_of_a_run_reading_specs().await;
    let mut updates = ui.updates("/api/v1/updates", None).await;
    ui.append(vec![
        posted("m2", 1, "amounts are integers"),
        run_started("e3", "r2", 1, "author", "2026-12-13T10:01:00Z"),
    ]);

    let (_, _, data) = updates.next().await;

    assert_eq!(data["id"], "e3");
}

#[tokio::test]
async fn shows_the_messages_of_a_run_to_a_caller_who_reads_all_it_read() {
    let ui = Fixture::seen_by(
        only(&["acme/shop", "acme/specs"]),
        vec![
            run_started("e0", "r1", 1, "author", "2026-12-13T09:00:00Z"),
            posted("m1", 1, "the spec says cents"),
        ],
    );
    save_manifest(&ui, "r1", None, &["acme/shop", "acme/specs"]).await;

    let page = ui.body("/api/v1/messages").await;

    assert_eq!(page["items"][0]["text"], "the spec says cents");
}

fn resumed(id: &str, run: &str, session: &str, time: &str) -> LoggedEvent {
    event(
        id,
        "run.started",
        time,
        &about(
            "acme/shop",
            1,
            &json!({"runId": run, "role": "author", "model": "claude-opus-5-5", "base": "abc123", "resumedSession": session}),
        ),
    )
}

/// `r1` read `acme/secret`, then `r2`, its context narrowed to `acme/shop`, resumed its
/// session `s-1` and wrote a transcript, seen by a caller who reads `readable`.
async fn resumed_after_reading_secret(readable: &[&str]) -> Fixture {
    let ui = Fixture::seen_by(
        only(readable),
        vec![
            run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
            resumed("e2", "r2", "s-1", "2026-12-13T11:00:00Z"),
        ],
    );
    save_manifest(&ui, "r1", Some("s-1"), &["acme/shop", "acme/secret"]).await;
    save_manifest(&ui, "r2", Some("s-1"), &["acme/shop"]).await;
    write_transcript(&ui, "r2", "s-1", &[agent_says("The secret says cents.")]);
    ui
}

#[tokio::test]
async fn hides_the_transcript_of_a_resumed_run_from_a_caller_who_cannot_read_what_its_session_read_before()
 {
    let ui = resumed_after_reading_secret(&["acme/shop"]).await;

    let (status, _, _) = ui.get("/api/v1/runs/r2/transcript").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shows_the_transcript_of_a_resumed_run_to_a_caller_who_reads_all_its_session_read() {
    let ui = resumed_after_reading_secret(&["acme/shop", "acme/secret"]).await;

    let page = ui.body("/api/v1/runs/r2/transcript").await;

    assert_eq!(page["items"][0]["text"], "The secret says cents.");
}

#[tokio::test]
async fn hides_the_transcript_of_a_resumed_run_once_an_earlier_run_has_no_manifest() {
    let ui = Fixture::seen_by(
        only(&["acme/shop"]),
        vec![
            run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
            resumed("e2", "r2", "s-1", "2026-12-13T11:00:00Z"),
        ],
    );
    save_manifest(&ui, "r2", Some("s-1"), &["acme/shop"]).await;
    write_transcript(&ui, "r2", "s-1", &[agent_says("Done.")]);

    let (status, _, _) = ui.get("/api/v1/runs/r2/transcript").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn hides_the_transcript_of_a_run_resumed_from_a_run_the_log_never_saw_that_resumed_another() {
    let ui = Fixture::seen_by(
        only(&["acme/shop"]),
        vec![
            run_started("e0", "r0", 1, "author", "2026-12-13T09:00:00Z"),
            resumed("e2", "r2", "s-1", "2026-12-13T11:00:00Z"),
        ],
    );
    save_manifest_at(
        &ui,
        "r0",
        Some("s-0"),
        &["acme/shop", "acme/secret"],
        "2026-12-13T09:00:00Z",
    )
    .await;
    save_manifest_at(
        &ui,
        "r1",
        Some("s-1"),
        &["acme/shop"],
        "2026-12-13T10:00:00Z",
    )
    .await;
    save_manifest_at(
        &ui,
        "r2",
        Some("s-1"),
        &["acme/shop"],
        "2026-12-13T11:00:00Z",
    )
    .await;
    write_transcript(&ui, "r2", "s-1", &[agent_says("The secret says cents.")]);

    let (status, _, _) = ui.get("/api/v1/runs/r2/transcript").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shows_the_transcript_of_a_resumed_run_to_a_caller_who_reads_what_every_earlier_run_read() {
    let ui = Fixture::seen_by(
        only(&["acme/shop", "acme/secret"]),
        vec![
            run_started("e0", "r0", 1, "author", "2026-12-13T09:00:00Z"),
            resumed("e2", "r2", "s-1", "2026-12-13T11:00:00Z"),
        ],
    );
    save_manifest_at(
        &ui,
        "r0",
        Some("s-0"),
        &["acme/shop", "acme/secret"],
        "2026-12-13T09:00:00Z",
    )
    .await;
    save_manifest_at(
        &ui,
        "r1",
        Some("s-1"),
        &["acme/shop"],
        "2026-12-13T10:00:00Z",
    )
    .await;
    save_manifest_at(
        &ui,
        "r2",
        Some("s-1"),
        &["acme/shop"],
        "2026-12-13T11:00:00Z",
    )
    .await;
    write_transcript(&ui, "r2", "s-1", &[agent_says("The secret says cents.")]);

    let page = ui.body("/api/v1/runs/r2/transcript").await;

    assert_eq!(page["items"][0]["text"], "The secret says cents.");
}

#[tokio::test]
async fn reads_the_manifest_of_a_run_that_posted_a_message_once() {
    let ui = Fixture::seen_by(
        only(&["acme/shop"]),
        vec![
            run_started("e0", "r1", 1, "author", "2026-12-13T09:00:00Z"),
            posted("m1", 1, "amounts are in cents"),
        ],
    );
    save_manifest(&ui, "r1", None, &["acme/shop"]).await;
    ui.body("/api/v1/messages").await;
    std::fs::remove_file(ui.dir.path().join("artifacts/runs/r1/manifest.json")).unwrap();

    let page = ui.body("/api/v1/messages").await;

    assert_eq!(ids(&page, "id"), ["m1"]);
}

#[tokio::test]
async fn hides_the_transcript_of_a_resumed_run_whose_session_began_in_a_run_the_log_never_saw() {
    let ui = Fixture::seen_by(
        only(&["acme/shop"]),
        vec![
            resumed("e2", "r2", "s-1", "2026-12-13T11:00:00Z"),
            resumed("e3", "r3", "s-1", "2026-12-13T12:00:00Z"),
        ],
    );
    save_manifest_at(
        &ui,
        "r1",
        Some("s-1"),
        &["acme/shop", "acme/secret"],
        "2026-12-13T10:00:00Z",
    )
    .await;
    save_manifest_at(
        &ui,
        "r2",
        Some("s-1"),
        &["acme/shop"],
        "2026-12-13T11:00:00Z",
    )
    .await;
    save_manifest_at(
        &ui,
        "r3",
        Some("s-1"),
        &["acme/shop"],
        "2026-12-13T12:00:00Z",
    )
    .await;
    write_transcript(&ui, "r3", "s-1", &[agent_says("The secret says cents.")]);

    let (status, _, _) = ui.get("/api/v1/runs/r3/transcript").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A run `r1` whose manifest was missing when its mirrors were asked `ago`, and has been
/// written since, with its transcript.
async fn manifest_written_after_asking(ago: jiff::SignedDuration) -> Fixture {
    let ui = Fixture::seen_by(
        only(&["acme/shop"]),
        vec![run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z")],
    );
    ui.state
        .learn_mirrors(["r1".to_owned()], jiff::Timestamp::now() - ago)
        .await;
    save_manifest(&ui, "r1", Some("s-1"), &["acme/shop"]).await;
    write_transcript(&ui, "r1", "s-1", &[agent_says("Done.")]);
    ui
}

#[tokio::test]
async fn asks_no_more_for_a_while_about_a_run_whose_manifest_was_missing() {
    let ui = manifest_written_after_asking(jiff::SignedDuration::ZERO).await;

    let (status, _, _) = ui.get("/api/v1/runs/r1/transcript").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn asks_again_about_a_run_whose_manifest_was_missing_thirty_seconds_ago() {
    let ui = manifest_written_after_asking(jiff::SignedDuration::from_secs(31)).await;

    let (status, _, _) = ui.get("/api/v1/runs/r1/transcript").await;

    assert_eq!(status, StatusCode::OK);
}
