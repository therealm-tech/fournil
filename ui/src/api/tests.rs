use axum::body::Body;
use axum::http::{Request, StatusCode};
use domain::config::Component;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::forge::PullRequestState;
use domain::repo::RepoRef;
use domain::run::RunId;
use domain::ticket::{Access, Account, DependencyStatus, ProfileLabel, TicketState};
use serde_json::{Value, json};
use sqlx::PgPool;
use store_postgres::artifacts::PgArtifactStore;
use store_postgres::testing::{as_component, unreachable};
use tokio_stream::StreamExt;
use tower::ServiceExt;

use super::router;
use crate::access::Gate;
use crate::forge::ForgeSnapshot;
use crate::forge::tests::{issue, pull_request, ticket};
use crate::index::LoggedEvent;
use crate::state::AppState;
use crate::testing::{about, caller, config, event, run_ended, run_started, unpriced_run_ended};

const NOW: &str = "2026-12-13T12:00:00Z";
const LOOPBACK_HOST: &str = "127.0.0.1:8080";

/// A UI whose log holds `events`, on no database unless it is made over one.
struct Fixture {
    _dir: tempfile::TempDir,
    state: AppState,
}

impl Fixture {
    /// Seen by a signed-in account.
    fn new(events: Vec<LoggedEvent>) -> Self {
        Self::seen_by(Gate::As(Some(caller())), events)
    }

    fn seen_by(gate: Gate, events: Vec<LoggedEvent>) -> Self {
        Self::reading(unreachable(), gate, events)
    }

    /// Seen by a signed-in account, over the artifacts of `pool`.
    async fn over(pool: &PgPool, events: Vec<LoggedEvent>) -> Self {
        let pool = as_component(pool, Component::Ui).await;
        Self::reading(pool, Gate::As(Some(caller())), events)
    }

    fn reading(pool: PgPool, gate: Gate, events: Vec<LoggedEvent>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(
            config(dir.path()),
            gate,
            PgArtifactStore::new(pool),
            crate::models::Models::none(),
            tokio_util::sync::CancellationToken::new(),
        );
        let fixture = Self { _dir: dir, state };
        fixture.append(events);
        fixture
    }

    fn forge(self, change: impl FnOnce(&mut ForgeSnapshot)) -> Self {
        change(&mut self.state.forge_lock().write().unwrap());
        self
    }

    fn append(&self, events: Vec<LoggedEvent>) {
        self.state.ingest(events, NOW.parse().unwrap());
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

fn tracked(issues: Vec<domain::ticket::Issue>) -> impl FnOnce(&mut ForgeSnapshot) {
    move |forge| forge.set_tracked(&issues)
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
            &json!({"projects": [crate::testing::PROJECT], "runId": "r1", "role": "author", "text": text}),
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
            &json!({"projects": [crate::testing::PROJECT], "runId": run, "role": "author", "messageIds": messages}),
        ),
    )
}

/// The store as the runner writes it, `run` on the session `session` in it.
pub(crate) async fn runner_store(pool: &PgPool, run: &str, session: &str) -> PgArtifactStore {
    let store = PgArtifactStore::new(as_component(pool, Component::Scheduler).await);
    let manifest = crate::testing::manifest(run, Some(session), &[]);
    store.save_manifest(&manifest).await.unwrap();
    store
}

/// Adds `lines` to the transcript of `session` from the byte `at` on; returns where it ends.
pub(crate) async fn write_transcript(
    store: &PgArtifactStore,
    run: &str,
    session: &str,
    at: u64,
    lines: &[Value],
) -> u64 {
    let file = format!("sessions/--workspace--/2026-12-13T10-00-00-000Z_{session}.jsonl");
    let text: String = lines.iter().map(|l| l.to_string() + "\n").collect();
    store
        .append_state(&RunId(run.into()), file.as_ref(), at, text.as_bytes())
        .await
        .unwrap();
    at + text.len() as u64
}

pub(crate) fn agent_says(text: &str) -> Value {
    json!({"type": "message", "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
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
            "/api/v1/default-quotas",
            "/api/v1/identities/{identityId}",
            "/api/v1/invitations",
            "/api/v1/invitations/{invitationId}",
            "/api/v1/membership-previews",
            "/api/v1/memberships",
            "/api/v1/password-changes",
            "/api/v1/quota-exceptions",
            "/api/v1/quota-exceptions/{userId}",
            "/api/v1/session",
            "/api/v1/tokens",
            "/api/v1/tokens/{tokenId}",
            "/api/v1/users",
            "/api/v1/users/{userId}",
            "/api/v1/users/{userId}/password-resets",
            "/api/v1/workspaces",
            "/api/v1/workspaces/{workspaceSlug}",
            "/api/v1/workspaces/{workspaceSlug}/budgets",
            "/api/v1/workspaces/{workspaceSlug}/budgets/{budgetId}",
            "/api/v1/workspaces/{workspaceSlug}/costs",
            "/api/v1/workspaces/{workspaceSlug}/default-project",
            "/api/v1/workspaces/{workspaceSlug}/defaults",
            "/api/v1/workspaces/{workspaceSlug}/events",
            "/api/v1/workspaces/{workspaceSlug}/forge-connections",
            "/api/v1/workspaces/{workspaceSlug}/forge-connections/{connectionId}",
            "/api/v1/workspaces/{workspaceSlug}/forge-connections/{connectionId}/repositories",
            "/api/v1/workspaces/{workspaceSlug}/invitations",
            "/api/v1/workspaces/{workspaceSlug}/invitations/{invitationId}",
            "/api/v1/workspaces/{workspaceSlug}/members",
            "/api/v1/workspaces/{workspaceSlug}/members/{userId}",
            "/api/v1/workspaces/{workspaceSlug}/messages",
            "/api/v1/workspaces/{workspaceSlug}/model-providers",
            "/api/v1/workspaces/{workspaceSlug}/model-providers/{providerId}",
            "/api/v1/workspaces/{workspaceSlug}/model-providers/{providerId}/models",
            "/api/v1/workspaces/{workspaceSlug}/profiles",
            "/api/v1/workspaces/{workspaceSlug}/profiles/{profileName}",
            "/api/v1/workspaces/{workspaceSlug}/projects",
            "/api/v1/workspaces/{workspaceSlug}/projects/{projectId}",
            "/api/v1/workspaces/{workspaceSlug}/repositories",
            "/api/v1/workspaces/{workspaceSlug}/repositories/{repositoryId}",
            "/api/v1/workspaces/{workspaceSlug}/repositories/{repositoryId}/projects",
            "/api/v1/workspaces/{workspaceSlug}/repositories/{repositoryId}/settings",
            "/api/v1/workspaces/{workspaceSlug}/runs",
            "/api/v1/workspaces/{workspaceSlug}/runs/{runId}",
            "/api/v1/workspaces/{workspaceSlug}/runs/{runId}/transcript",
            "/api/v1/workspaces/{workspaceSlug}/sensitive-paths",
            "/api/v1/workspaces/{workspaceSlug}/tickets",
            "/api/v1/workspaces/{workspaceSlug}/tickets/{ticketId}",
            "/api/v1/workspaces/{workspaceSlug}/updates",
            "/api/v1/workspaces/{workspaceSlug}/webhooks",
            "/api/v1/workspaces/{workspaceSlug}/webhooks/{webhookId}",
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

    let content = &document["paths"]["/api/v1/workspaces/{workspaceSlug}/updates"]["get"]["responses"]
        ["200"]["content"];
    assert!(content.get("text/event-stream").is_some(), "{content}");
}

#[tokio::test]
async fn refuses_a_page_larger_than_the_maximum() {
    let ui = Fixture::new(Vec::new());

    let (status, _, body) = ui.get("/api/v1/workspaces/acme/runs?perPage=1000").await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["type"], "invalid");
}

#[tokio::test]
async fn takes_a_percent_encoded_repository_id_as_one_segment() {
    let ui = Fixture::new(Vec::new());

    let (status, _, body) = ui
        .get("/api/v1/workspaces/acme/repositories/github.com%3Aacme%2Fshop")
        .await;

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
async fn lists_the_projects_with_the_defaults_budgets() {
    let ui = Fixture::new(Vec::new());

    let page = ui.body("/api/v1/workspaces/acme/projects").await;

    assert_eq!(ids(&page, "name"), ["shop"]);
    assert_eq!(page["items"][0]["repositories"], 3);
    assert_eq!(
        page["items"][0]["budgets"],
        json!({"attempts": 3, "perTicketUsd": 10.0, "perDayUsd": null})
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

    let run = ui.body("/api/v1/workspaces/acme/runs/r1").await;

    assert_eq!(
        run["cost"],
        json!({"usd": null, "tokens": 42_000, "unpricedRuns": 1, "complete": true})
    );
}

#[tokio::test]
async fn gives_a_ticket_the_budget_of_the_profile_a_maintainer_labelled_it_with() {
    let mut labelled = issue(1, "t", TicketState::Ci);
    labelled.profile_labels = vec![ProfileLabel {
        name: "fast".into(),
        applied_by: Some(Account {
            login: "lead".into(),
            access: Access::Admin,
        }),
    }];
    let ui = Fixture::new(Vec::new()).forge(tracked(vec![labelled]));

    let ticket = ui
        .body("/api/v1/workspaces/acme/tickets/github.com%3Aacme%2Fshop%231")
        .await;

    assert_eq!(ticket["budgetUsd"], 2.0);
    assert_eq!(ticket["attempts"]["limit"], 1);
}

#[tokio::test]
async fn keeps_the_defaults_budget_for_a_profile_label_below_triage() {
    let mut labelled = issue(1, "t", TicketState::Ci);
    labelled.profile_labels = vec![ProfileLabel {
        name: "fast".into(),
        applied_by: Some(Account {
            login: "ada".into(),
            access: Access::Read,
        }),
    }];
    let ui = Fixture::new(Vec::new()).forge(tracked(vec![labelled]));

    let ticket = ui
        .body("/api/v1/workspaces/acme/tickets/github.com%3Aacme%2Fshop%231")
        .await;

    assert_eq!(ticket["budgetUsd"], 10.0);
}

#[tokio::test]
async fn adds_up_the_dollars_of_the_priced_runs_and_the_tokens_of_all_apart() {
    let ui = Fixture::new(vec![
        run_ended("e1", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
        unpriced_run_ended("e2", "r2", 1, 42_000, "2026-12-13T10:20:00Z"),
    ])
    .forge(tracked(vec![issue(1, "t", TicketState::Ci)]));

    let ticket = ui
        .body("/api/v1/workspaces/acme/tickets/github.com%3Aacme%2Fshop%231")
        .await;

    assert_eq!(
        ticket["cost"],
        json!({"usd": 1.0, "tokens": 42_000, "unpricedRuns": 1, "complete": true})
    );
    assert_eq!(ticket["budgetUsd"], 10.0);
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

    let page = ui.body("/api/v1/workspaces/acme/repositories").await;

    assert_eq!(
        ids(&page, "id"),
        [
            "github.com:acme/billing",
            "github.com:acme/blog",
            "github.com:acme/shop"
        ]
    );
    assert_eq!(page["items"][2]["activeRuns"], 1);
    assert_eq!(page["items"][2]["url"], "https://github.com/acme/shop");
}

#[tokio::test]
async fn shows_a_tracked_ticket_with_its_title_and_label_from_the_forge() {
    let ui = Fixture::new(Vec::new()).forge(tracked(vec![issue(
        1,
        "Add a --json flag",
        TicketState::Review,
    )]));

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    let ticket = &page["items"][0];
    assert_eq!(ticket["id"], "github.com:acme/shop#1");
    assert_eq!(ticket["title"], "Add a --json flag");
    assert_eq!(ticket["state"], "review");
    assert_eq!(ticket["url"], "https://github.com/acme/shop/issues/1");
}

#[tokio::test]
async fn shows_a_ticket_of_the_log_merged_since() {
    let ui = Fixture::new(vec![moved(
        "e1",
        4,
        None,
        "issue_closed",
        "2026-12-13T10:00:00Z",
    )])
    .forge(|forge| forge.set_status(ticket(4), DependencyStatus::Merged));

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    let ticket = &page["items"][0];
    assert_eq!(ticket["state"], "merged");
    assert_eq!(ticket["title"], "Add a --json flag");
    assert_eq!(ticket["since"], "2026-12-13T10:00:00Z");
}

#[tokio::test]
async fn keeps_the_tickets_in_the_states_asked_for() {
    let ui = Fixture::new(Vec::new()).forge(tracked(vec![
        issue(1, "one", TicketState::Review),
        issue(2, "two", TicketState::Running),
    ]));

    let page = ui
        .body("/api/v1/workspaces/acme/tickets?state=running,ci")
        .await;

    assert_eq!(ids(&page, "id"), ["github.com:acme/shop#2"]);
}

#[tokio::test]
async fn keeps_the_title_its_last_run_logged_of_a_ticket_never_observed() {
    let started = event(
        "e1",
        "run.started",
        "2026-12-13T08:00:00Z",
        &about(
            "acme/shop",
            4,
            &json!({"runId": "r1", "role": "author", "model": "m", "base": "abc123", "title": "Add a --json flag"}),
        ),
    );
    let ui = Fixture::new(vec![
        started,
        moved("e2", 4, None, "issue_closed", "2026-12-13T09:00:00Z"),
    ]);

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(page["items"][0]["title"], "Add a --json flag");
}

/// A ticket in `ci` as the forge said at 10:00, and a move to `review` logged at `moved_at`.
fn observed_then_moved(moved_at: &str) -> Fixture {
    Fixture::new(vec![moved("e1", 1, Some("review"), "ci_green", moved_at)]).forge(|forge| {
        forge.set_tracked(&[issue(1, "one", TicketState::Ci)]);
        forge.set_observed_at("2026-12-13T10:00:00Z".parse().unwrap());
    })
}

#[tokio::test]
async fn shows_the_state_the_tick_of_the_last_pass_moved_a_ticket_to() {
    let ui = observed_then_moved("2026-12-13T10:00:00Z");

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(page["items"][0]["state"], "review");
}

#[tokio::test]
async fn shows_the_state_the_forge_said_after_the_last_move() {
    let ui = observed_then_moved("2026-12-13T09:59:00Z");

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(page["items"][0]["state"], "ci");
}

#[tokio::test]
async fn prefers_the_title_the_forge_reads_now() {
    let ui =
        Fixture::new(vec![run_started_under("e1", "r1", 1, "fast")]).forge(tracked(vec![issue(
            1,
            "Renamed on the forge",
            TicketState::Running,
        )]));

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(page["items"][0]["title"], "Renamed on the forge");
}

/// The start of an `author` run of `issue` counted against `profile`.
fn run_started_under(id: &str, run: &str, issue: u64, profile: &str) -> LoggedEvent {
    event(
        id,
        "run.started",
        "2026-12-13T08:00:00Z",
        &about(
            "acme/shop",
            issue,
            &json!({"runId": run, "role": "author", "model": "m", "base": "abc123", "profile": profile, "title": "As the run started"}),
        ),
    )
}

fn labelled_by_a_maintainer(number: u64, profile: &str) -> domain::ticket::Issue {
    let mut labelled = issue(number, "t", TicketState::Running);
    labelled.profile_labels = vec![ProfileLabel {
        name: profile.into(),
        applied_by: Some(Account {
            login: "lead".into(),
            access: Access::Admin,
        }),
    }];
    labelled
}

#[tokio::test]
async fn keeps_the_tickets_of_the_profile_asked_for() {
    let ui = Fixture::new(Vec::new()).forge(tracked(vec![
        labelled_by_a_maintainer(1, "fast"),
        issue(2, "t", TicketState::Running),
    ]));

    let page = ui
        .body("/api/v1/workspaces/acme/tickets?profileName=fast")
        .await;

    assert_eq!(ids(&page, "id"), ["github.com:acme/shop#1"]);
    assert_eq!(page["items"][0]["profileName"], "fast");
}

#[tokio::test]
async fn keeps_the_tickets_on_the_defaults_when_asked_for_defaults() {
    let ui = Fixture::new(Vec::new()).forge(tracked(vec![
        labelled_by_a_maintainer(1, "fast"),
        issue(2, "t", TicketState::Running),
    ]));

    let page = ui
        .body("/api/v1/workspaces/acme/tickets?profileName=defaults")
        .await;

    assert_eq!(ids(&page, "id"), ["github.com:acme/shop#2"]);
    assert_eq!(page["items"][0]["profileName"], Value::Null);
}

#[tokio::test]
async fn gives_a_closed_ticket_the_profile_and_budget_its_latest_run_counted_against() {
    let ui = Fixture::new(vec![
        run_started_under("e1", "r1", 4, "fast"),
        moved("e2", 4, None, "issue_closed", "2026-12-13T09:00:00Z"),
    ])
    .forge(|forge| forge.set_status(ticket(4), DependencyStatus::Closed));

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(page["items"][0]["profileName"], "fast");
    assert_eq!(page["items"][0]["budgetUsd"], 2.0);
}

#[tokio::test]
async fn refuses_a_ticket_state_that_does_not_exist() {
    let ui = Fixture::new(Vec::new());

    let (status, _, _) = ui
        .get("/api/v1/workspaces/acme/tickets?state=sleeping")
        .await;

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

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(
        ids(&page, "id"),
        ["github.com:acme/shop#2", "github.com:acme/shop#1"]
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

    let page = ui
        .body("/api/v1/workspaces/acme/tickets?attention=true")
        .await;

    let attention = &page["items"][0]["attention"];
    assert_eq!(attention["reason"], "questions");
    assert_eq!(attention["questions"], json!(["Which currency?"]));
}

/// The alert that ticket 1 is blocked since 08:00, sent at 10:00.
fn stuck(id: &str) -> LoggedEvent {
    event(
        id,
        "ticket.stuck",
        "2026-12-13T10:00:00Z",
        &about(
            "acme/shop",
            1,
            &json!({"blockedSince": "2026-12-13T08:00:00Z", "waitsOn": []}),
        ),
    )
}

#[tokio::test]
async fn counts_a_ticket_blocked_for_too_long_among_those_waiting_on_a_person() {
    let ui =
        Fixture::new(vec![stuck("e1")]).forge(tracked(vec![issue(1, "t", TicketState::Blocked)]));

    let page = ui
        .body("/api/v1/workspaces/acme/tickets?attention=true")
        .await;

    assert_eq!(page["items"][0]["attention"]["reason"], "stuck");
    assert_eq!(page["items"][0]["since"], "2026-12-13T08:00:00Z");
}

#[tokio::test]
async fn drops_the_alert_of_a_ticket_no_longer_blocked() {
    let ui = Fixture::new(vec![
        stuck("e1"),
        moved(
            "e2",
            1,
            Some("queued"),
            "prerequisites_met",
            "2026-12-13T11:00:00Z",
        ),
        moved(
            "e3",
            1,
            Some("blocked"),
            "spec_passed",
            "2026-12-13T11:30:00Z",
        ),
    ])
    .forge(tracked(vec![issue(1, "t", TicketState::Blocked)]));

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(page["items"][0]["attention"], Value::Null);
}

#[tokio::test]
async fn names_what_stopped_a_ticket_by_its_code() {
    let ui = Fixture::new(vec![moved(
        "e1",
        1,
        Some("needs-human"),
        "profile_labels_conflict",
        "2026-12-13T10:00:00Z",
    )])
    .forge(tracked(vec![issue(1, "t", TicketState::NeedsHuman)]));

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(
        page["items"][0]["attention"]["trigger"],
        "profile_labels_conflict"
    );
}

#[tokio::test]
async fn waits_only_on_the_dependencies_not_merged() {
    let mut blocked = issue(1, "t", TicketState::Blocked);
    blocked.depends_on = vec![ticket(2), ticket(3)];
    blocked.ready_at = Some("2026-12-13T07:00:00Z".parse().unwrap());
    let ui = Fixture::new(Vec::new())
        .forge(tracked(vec![blocked, issue(2, "t", TicketState::Running)]))
        .forge(|forge| forge.set_status(ticket(3), DependencyStatus::Merged));

    let page = ui
        .body("/api/v1/workspaces/acme/tickets?state=blocked")
        .await;

    let ticket = &page["items"][0];
    assert_eq!(ticket["waitsOn"], json!(["github.com:acme/shop#2"]));
    assert_eq!(ticket["readyAt"], "2026-12-13T07:00:00Z");
}

#[tokio::test]
async fn ranks_a_ticket_by_its_repositorys_priority_labels() {
    let mut urgent = issue(1, "t", TicketState::Queued);
    urgent.labels = vec!["bug".into(), "p1".into()];
    let ui =
        Fixture::new(Vec::new()).forge(tracked(vec![urgent, issue(2, "t", TicketState::Queued)]));

    let page = ui.body("/api/v1/workspaces/acme/tickets").await;

    let priorities: Vec<_> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["issue"].clone(), t["priority"].clone()))
        .collect();
    assert!(priorities.contains(&(json!(1), json!({"label": "P1", "rank": 2}))));
    assert!(priorities.contains(&(json!(2), json!(null))));
}

#[tokio::test]
async fn keeps_the_tickets_that_entered_their_state_since_the_time_asked_for() {
    let ui = Fixture::new(vec![
        moved("e1", 1, None, "issue_closed", "2026-12-01T10:00:00Z"),
        moved("e2", 2, None, "issue_closed", "2026-12-12T10:00:00Z"),
    ])
    .forge(|forge| {
        forge.set_status(ticket(1), DependencyStatus::Merged);
        forge.set_status(ticket(2), DependencyStatus::Merged);
    });

    let page = ui
        .body("/api/v1/workspaces/acme/tickets?state=merged&since=2026-12-06T12:00:00Z")
        .await;

    assert_eq!(ids(&page, "id"), ["github.com:acme/shop#2"]);
}

#[tokio::test]
async fn shows_a_tickets_pull_request_and_its_ci_from_the_forge() {
    let ui = Fixture::new(Vec::new())
        .forge(tracked(vec![issue(1, "t", TicketState::Ci)]))
        .forge(|forge| {
            forge.set_pull_request(ticket(1), pull_request(1, PullRequestState::Open));
        });

    let ticket = ui
        .body("/api/v1/workspaces/acme/tickets/github.com%3Aacme%2Fshop%231")
        .await;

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

    let ticket = ui
        .body("/api/v1/workspaces/acme/tickets/github.com%3Aacme%2Fshop%231")
        .await;

    assert_eq!(ticket["attempts"], json!({"used": 2, "limit": 3}));
    assert_eq!(
        ticket["cost"],
        json!({"usd": 1.5, "tokens": 0, "unpricedRuns": 0, "complete": true})
    );
}

#[tokio::test]
async fn answers_not_found_for_a_ticket_no_one_saw() {
    let ui = Fixture::new(Vec::new());

    let (status, _, _) = ui
        .get("/api/v1/workspaces/acme/tickets/github.com%3Aacme%2Fshop%2399")
        .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn lists_the_runs_latest_started_first() {
    let ui = Fixture::new(vec![
        run_started("e1", "r1", 1, "spec_check", "2026-12-13T09:00:00Z"),
        run_started("e2", "r2", 1, "author", "2026-12-13T10:00:00Z"),
    ]);

    let page = ui.body("/api/v1/workspaces/acme/runs").await;

    assert_eq!(ids(&page, "id"), ["r2", "r1"]);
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

    let page = ui.body("/api/v1/workspaces/acme/runs?active=true").await;

    assert_eq!(
        page["items"][0]["cost"],
        json!({"usd": 0.0, "tokens": 0, "unpricedRuns": 0, "complete": false})
    );
    assert_eq!(page["items"][0]["end"], Value::Null);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_a_runs_session_from_its_manifest(pool: PgPool) {
    let ui = Fixture::over(
        &pool,
        vec![run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z")],
    )
    .await;
    runner_store(&pool, "r1", "s-1").await;

    let run = ui.body("/api/v1/workspaces/acme/runs/r1").await;

    assert_eq!(run["session"], "s-1");
    assert_eq!(run["baseCommit"], "abc123");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reads_a_runs_transcript_from_its_engine_state(pool: PgPool) {
    let ui = Fixture::over(
        &pool,
        vec![run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z")],
    )
    .await;
    let store = runner_store(&pool, "r1", "s-1").await;
    write_transcript(
        &store,
        "r1",
        "s-1",
        0,
        &[
            json!({"type": "message", "message": {"role": "user", "content": "Add a --json flag"}}),
            agent_says("Done."),
        ],
    )
    .await;

    let page = ui.body("/api/v1/workspaces/acme/runs/r1/transcript").await;

    assert_eq!(page["total"], 2);
    assert_eq!(page["items"][1]["kind"], "agent");
    assert_eq!(page["items"][1]["text"], "Done.");
}

/// A run whose transcript has `steps` steps, more than one read of the store returns.
async fn long_transcript(pool: &PgPool, steps: u64) -> Fixture {
    let started = run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z");
    let ui = Fixture::over(pool, vec![started]).await;
    let store = runner_store(pool, "r1", "s-1").await;
    let mut end = 0;
    for step in 0..steps {
        end = write_transcript(&store, "r1", "s-1", end, &[agent_says(&step.to_string())]).await;
    }
    ui
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_a_page_of_a_transcript_that_spans_two_reads_of_the_store(pool: PgPool) {
    let ui = long_transcript(&pool, 40).await;

    let page = ui
        .body("/api/v1/workspaces/acme/runs/r1/transcript?page=2&perPage=12")
        .await;

    let texts: Vec<_> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["text"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(texts, (12..24).map(|n| n.to_string()).collect::<Vec<_>>());
    assert_eq!(page["total"], 40);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_no_step_past_the_end_of_a_transcript(pool: PgPool) {
    let ui = long_transcript(&pool, 3).await;

    let page = ui
        .body("/api/v1/workspaces/acme/runs/r1/transcript?page=2&perPage=12")
        .await;

    assert_eq!(page["items"], json!([]));
    assert_eq!(page["total"], 3);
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

    let page = ui.body("/api/v1/workspaces/acme/runs/r1/transcript").await;

    assert_eq!(page["total"], 0);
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

    let page = ui.body("/api/v1/workspaces/acme/costs?groupBy=day").await;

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

    let page = ui
        .body("/api/v1/workspaces/acme/costs?groupBy=ticket")
        .await;

    assert_eq!(
        ids(&page, "key"),
        ["github.com:acme/shop#2", "github.com:acme/shop#1"]
    );
}

#[tokio::test]
async fn sums_costs_per_profile_with_the_defaults_and_ranks_those_with_no_price_by_tokens() {
    let ui = Fixture::new(vec![
        run_started_under("e1", "r1", 1, "fast"),
        run_ended("e2", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
        run_started("e3", "r2", 2, "author", "2026-12-13T10:00:00Z"),
        unpriced_run_ended("e4", "r2", 2, 42_000, "2026-12-13T10:20:00Z"),
        run_started_under("e5", "r3", 3, "local"),
        unpriced_run_ended("e6", "r3", 3, 50_000, "2026-12-13T10:20:00Z"),
    ]);

    let page = ui
        .body("/api/v1/workspaces/acme/costs?groupBy=profile")
        .await;

    assert_eq!(ids(&page, "key"), ["fast", "local", "defaults"]);
    assert_eq!(page["items"][1]["cost"]["usd"], Value::Null);
    assert_eq!(page["items"][1]["cost"]["tokens"], 50_000);
}

#[tokio::test]
async fn lists_the_profiles_that_spent_nothing_with_the_costs_per_profile() {
    let ui = Fixture::new(Vec::new());

    let page = ui
        .body("/api/v1/workspaces/acme/costs?groupBy=profile")
        .await;

    assert_eq!(ids(&page, "key"), ["defaults", "fast"]);
    assert_eq!(page["items"][0]["runs"], 0);
}

#[tokio::test]
async fn marks_a_cost_partial_when_one_of_its_runs_is_still_going() {
    let ui = Fixture::new(vec![
        run_ended("e1", "r1", 1, "finished", 1.0, "2026-12-13T10:10:00Z"),
        run_started("e2", "r2", 1, "author", "2026-12-13T11:00:00Z"),
    ])
    .forge(tracked(vec![issue(1, "t", TicketState::Running)]));

    let page = ui
        .body("/api/v1/workspaces/acme/costs?groupBy=ticket")
        .await;

    assert_eq!(page["items"][0]["key"], "github.com:acme/shop#1");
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

    let page = ui.body("/api/v1/workspaces/acme/events").await;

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

    let page = ui
        .body("/api/v1/workspaces/acme/events?untilId=e3&perPage=2&page=2")
        .await;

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
        .body("/api/v1/workspaces/acme/events?ticketId=github.com%3Aacme%2Fshop%232")
        .await;

    assert_eq!(ids(&page, "id"), ["e2"]);
}

#[tokio::test]
async fn refuses_an_anchor_that_is_no_event() {
    let ui = Fixture::new(Vec::new());

    let (status, _, _) = ui.get("/api/v1/workspaces/acme/events?untilId=nope").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn lists_the_messages_newest_first_with_the_runs_that_read_them() {
    let ui = Fixture::new(vec![
        posted("m1", 1, "currency is required"),
        posted("m2", 1, "amounts are in cents"),
        read_by("e3", "acme/billing", 2, "r2", &["m1"]),
    ]);

    let page = ui.body("/api/v1/workspaces/acme/messages").await;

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
        .body("/api/v1/workspaces/acme/messages?ticketId=github.com%3Aacme%2Fbilling%232&direction=received")
        .await;

    assert_eq!(ids(&page, "id"), ["m1"]);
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
    let mut updates = ui.updates("/api/v1/workspaces/acme/updates", None).await;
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
    let mut updates = ui
        .updates("/api/v1/workspaces/acme/updates", Some("e1."))
        .await;

    let (_, _, data) = updates.next().await;

    assert_eq!(data["id"], "e2");
}

#[tokio::test(start_paused = true)]
async fn sends_a_heartbeat_when_nothing_happens() {
    let ui = Fixture::new(Vec::new());
    let mut updates = ui.updates("/api/v1/workspaces/acme/updates", None).await;

    let (name, id, data) = updates.next().await;

    assert_eq!(name, "heartbeat");
    assert_eq!(id, None);
    assert_eq!(data["indexedAt"], NOW);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn streams_the_steps_a_running_session_adds_to_its_transcript(pool: PgPool) {
    let ui = Fixture::over(
        &pool,
        vec![run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z")],
    )
    .await;
    let store = runner_store(&pool, "r1", "s-1").await;
    let end = write_transcript(&store, "r1", "s-1", 0, &[agent_says("Reading the CLI.")]).await;
    let mut updates = ui
        .updates("/api/v1/workspaces/acme/updates?runId=r1", None)
        .await;
    write_transcript(&store, "r1", "s-1", end, &[agent_says("Done.")]).await;

    let (name, id, data) = updates.next().await;

    assert_eq!(name, "transcript");
    assert_eq!(id.as_deref(), Some("e1.2"));
    assert_eq!(data["runId"], "r1");
    assert_eq!(data["entry"]["text"], "Done.");
}

fn shop() -> RepoRef {
    RepoRef::new("github.com", "acme/shop")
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
async fn hides_an_operator_wide_event_from_a_workspace() {
    let ui = Fixture::new(vec![budget_exceeded("e1")]);

    let page = ui.body("/api/v1/workspaces/acme/events").await;

    assert_eq!(ids(&page, "id"), [] as [&str; 0]);
}

#[tokio::test]
async fn ends_the_update_stream_once_its_viewer_must_be_checked_again() {
    let mut viewer = caller();
    viewer.until = jiff::Timestamp::now() + jiff::SignedDuration::from_millis(300);
    let ui = Fixture::seen_by(Gate::As(Some(viewer)), Vec::new());
    let response = router(ui.state.clone())
        .oneshot(
            Request::get("/api/v1/workspaces/acme/updates")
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
async fn answers_401_to_a_caller_who_is_not_signed_in() {
    let ui = Fixture::seen_by(Gate::As(None), Vec::new());

    let (status, _, body) = ui.get("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["type"], "unauthenticated");
}

#[tokio::test]
async fn keeps_every_api_answer_out_of_caches() {
    let ui = Fixture::new(Vec::new());

    for uri in [
        "/api/v1/workspaces/acme/tickets",
        "/api/v1/workspaces/acme/tickets/nope",
        "/api/v1/workspaces/acme/updates",
    ] {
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

/// Seen by a viewer of the workspace.
fn viewer(events: Vec<LoggedEvent>) -> Fixture {
    Fixture::seen_by(
        Gate::Seated(caller(), store_postgres::workspaces::WorkspaceRole::Viewer),
        events,
    )
}

#[tokio::test]
async fn answers_a_workspace_the_caller_is_no_member_of_as_missing() {
    let ui = Fixture::new(Vec::new());

    let (status, _, _) = ui.get("/api/v1/workspaces/globex/tickets").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn lists_the_tickets_to_a_viewer() {
    let ui = viewer(Vec::new()).forge(tracked(vec![issue(1, "t", TicketState::Review)]));

    let (status, _, page) = ui.get("/api/v1/workspaces/acme/tickets").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&page, "id"), ["github.com:acme/shop#1"]);
}

#[tokio::test]
async fn keeps_the_questions_of_a_ticket_from_a_viewer() {
    let ui = viewer(vec![event(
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

    let page = ui
        .body("/api/v1/workspaces/acme/tickets?attention=true")
        .await;

    let attention = &page["items"][0]["attention"];
    assert_eq!(attention["reason"], "questions");
    assert_eq!(attention["questions"], json!([]));
}

#[tokio::test]
async fn keeps_the_free_text_of_an_event_from_a_viewer() {
    let ui = viewer(vec![event(
        "e1",
        "questions.posted",
        "2026-12-13T10:00:00Z",
        &about(
            "acme/shop",
            1,
            &json!({"runId": "r1", "questions": ["Which currency?"]}),
        ),
    )]);

    let page = ui.body("/api/v1/workspaces/acme/events").await;

    assert_eq!(page["items"][0]["data"].get("questions"), None);
    assert_eq!(page["items"][0]["data"]["runId"], "r1");
}

#[tokio::test]
async fn refuses_the_broker_messages_to_a_viewer() {
    let ui = viewer(vec![posted("m1", 1, "currency is required")]);

    let (status, _, _) = ui.get("/api/v1/workspaces/acme/messages").await;

    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn hides_the_broker_messages_from_a_viewers_events() {
    let ui = viewer(vec![posted("m1", 1, "currency is required")]);

    let page = ui.body("/api/v1/workspaces/acme/events").await;

    assert_eq!(page["total"], 0);
}

#[tokio::test]
async fn refuses_a_transcript_to_a_viewer() {
    let ui = viewer(vec![run_started(
        "e1",
        "r1",
        1,
        "author",
        "2026-12-13T10:00:00Z",
    )]);

    let (status, _, _) = ui.get("/api/v1/workspaces/acme/runs/r1/transcript").await;

    assert_eq!(status, StatusCode::FORBIDDEN);
}
