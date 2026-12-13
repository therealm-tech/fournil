//! A fake GitHub API for the unit tests: an app installed on `acme`, and helpers to answer
//! the requests of one test.

use domain::repo::{ForgeDirectory, ForgeId, ForgeKind, RepoRef};
use domain::ticket::{IssueNumber, TicketId};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::auth::tests::test_private_key;
use crate::{GithubForge, GithubSettings};

pub(crate) const BASE: &str = "/repos/acme/shop";

pub(crate) fn repo() -> RepoRef {
    RepoRef::new("github", "acme/shop")
}

pub(crate) fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: repo(),
        issue: IssueNumber(issue),
    }
}

pub(crate) fn user(login: &str) -> Value {
    json!({ "login": login, "type": "User" })
}

pub(crate) fn bot(login: &str) -> Value {
    json!({ "login": login, "type": "Bot" })
}

pub(crate) fn directory() -> ForgeDirectory {
    ForgeDirectory::default()
        .with(
            &ForgeId("github".into()),
            ForgeKind::Github,
            "https://github.com",
        )
        .with(
            &ForgeId("corp".into()),
            ForgeKind::Gitlab,
            "https://gitlab.corp.example",
        )
}

pub(crate) async fn installed_app(server: &MockServer, expires_at: &str) {
    respond(
        server,
        "GET",
        "/app/installations",
        200,
        json!([{ "id": 7, "account": { "login": "acme" } }]),
    )
    .await;
    respond(
        server,
        "POST",
        "/app/installations/7/access_tokens",
        201,
        json!({ "token": "ghs_test", "expires_at": expires_at }),
    )
    .await;
}

/// A forge backed by a fake API where the app is installed on `acme`.
pub(crate) async fn forge() -> (MockServer, GithubForge) {
    let server = MockServer::start().await;
    installed_app(&server, "2099-01-01T00:00:00Z").await;
    let forge = forge_on(&server);
    (server, forge)
}

pub(crate) fn forge_on(server: &MockServer) -> GithubForge {
    GithubForge::new(
        ForgeId("github".into()),
        &GithubSettings {
            web_url: "https://github.com".into(),
            api_url: server.uri(),
            app_id: 1,
            private_key: test_private_key(),
        },
        directory(),
    )
    .unwrap()
}

pub(crate) async fn respond(server: &MockServer, verb: &str, at: &str, status: u16, body: Value) {
    Mock::given(method(verb))
        .and(path(at))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

/// `main` with its head at `sha`, requiring the checks `required` through a ruleset.
pub(crate) async fn main_branch(server: &MockServer, sha: &str, required: &[&str]) {
    respond(
        server,
        "GET",
        &format!("{BASE}/branches/main"),
        200,
        json!({ "commit": { "sha": sha } }),
    )
    .await;
    let checks: Vec<Value> = required.iter().map(|c| json!({ "context": c })).collect();
    let rules = if checks.is_empty() {
        json!([])
    } else {
        json!([{
            "type": "required_status_checks",
            "parameters": { "required_status_checks": checks },
        }])
    };
    respond(
        server,
        "GET",
        &format!("{BASE}/rules/branches/main"),
        200,
        rules,
    )
    .await;
}

/// The check runs and commit statuses GitHub reports on `sha`.
pub(crate) async fn checks(server: &MockServer, sha: &str, runs: Value, statuses: Value) {
    respond(
        server,
        "GET",
        &format!("{BASE}/commits/{sha}/check-runs"),
        200,
        json!({ "total_count": 0, "check_runs": runs }),
    )
    .await;
    respond(
        server,
        "GET",
        &format!("{BASE}/commits/{sha}/status"),
        200,
        json!({ "state": "pending", "statuses": statuses }),
    )
    .await;
}

/// The requests the fake API received for `verb` on `at`, in order.
pub(crate) async fn received(server: &MockServer, verb: &str, at: &str) -> Vec<Request> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.method.as_str() == verb && r.url.path() == at)
        .collect()
}

pub(crate) fn body(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}
