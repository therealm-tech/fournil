//! Events and settings the tests build their scenarios from.

use domain::repo::RepoRef;
use domain::run::Manifest;
use serde_json::{Value, json};

use crate::access::Caller;
use crate::index::LoggedEvent;

/// One line of the log, as the writer appends it.
pub fn line(id: &str, kind: &str, time: &str, data: &Value) -> String {
    json!({
        "specversion": "1.0",
        "id": id,
        "source": "/fournil/scheduler",
        "type": format!("tech.therealm.fournil.{kind}"),
        "subject": "ticket/github:acme/shop#1",
        "time": time,
        "correlationid": "c",
        "causationid": "c",
        "datacontenttype": "application/json",
        "data": data,
    })
    .to_string()
}

pub fn event(id: &str, kind: &str, time: &str, data: &Value) -> LoggedEvent {
    LoggedEvent::parse(line(id, kind, time, data).as_bytes()).unwrap()
}

/// The `data` of an event about issue `issue` of `repository` on the `github` forge, with
/// `fields` added.
pub fn about(repository: &str, issue: u64, fields: &Value) -> Value {
    let mut data = json!({"forge": "github", "repository": repository, "issue": issue});
    if let (Some(data), Some(fields)) = (data.as_object_mut(), fields.as_object()) {
        data.extend(fields.clone());
    }
    data
}

pub fn run_started(id: &str, run: &str, issue: u64, role: &str, time: &str) -> LoggedEvent {
    event(
        id,
        "run.started",
        time,
        &about(
            "acme/shop",
            issue,
            &json!({"runId": run, "role": role, "model": "claude-opus-5-5", "base": "abc123", "resumedSession": null}),
        ),
    )
}

pub fn run_ended(id: &str, run: &str, issue: u64, end: &str, cost: f64, time: &str) -> LoggedEvent {
    event(
        id,
        "run.ended",
        time,
        &about(
            "acme/shop",
            issue,
            &json!({
                "runId": run, "role": "author", "milestone": "1.2.0", "end": end,
                "outcome": (end == "finished").then_some("done"), "costUsd": cost,
                "costComplete": end == "finished", "startedAt": "2026-12-13T10:00:00Z",
                "endedAt": time,
            }),
        ),
    )
}

/// The end of a finished `author` run whose model has no price, written with its tokens.
pub fn unpriced_run_ended(id: &str, run: &str, issue: u64, tokens: u64, time: &str) -> LoggedEvent {
    event(
        id,
        "run.ended",
        time,
        &about(
            "acme/shop",
            issue,
            &json!({
                "runId": run, "role": "author", "milestone": "1.2.0", "end": "finished",
                "outcome": "done", "costUsd": null, "tokens": tokens, "costComplete": true,
                "startedAt": "2026-12-13T10:00:00Z", "endedAt": time,
            }),
        ),
    )
}

/// The end of a `releaser` run of `acme/shop`, making the release commit of `version`.
pub fn releaser_ended(id: &str, run: &str, version: &str, cost: f64) -> LoggedEvent {
    let data = json!({
        "forge": "github", "repository": "acme/shop", "issue": null, "runId": run,
        "role": "releaser", "milestone": version, "end": "finished", "outcome": "done",
        "costUsd": cost, "costComplete": true, "startedAt": "2026-12-13T11:00:00Z",
        "endedAt": "2026-12-13T11:05:00Z",
    });
    let line = json!({
        "specversion": "1.0",
        "id": id,
        "source": "/fournil/publisher",
        "type": "tech.therealm.fournil.run.ended",
        "subject": format!("release/github:acme/shop@{version}"),
        "time": "2026-12-13T11:05:00Z",
        "correlationid": "c",
        "causationid": "c",
        "data": data,
    });
    LoggedEvent::parse(line.to_string().as_bytes()).unwrap()
}

/// The `data` of an event about the release `version` of `repository`, with `fields` added.
pub fn release(repository: &str, version: &str, fields: &Value) -> Value {
    let mut data = json!({"forge": "github", "repository": repository, "version": version});
    if let (Some(data), Some(fields)) = (data.as_object_mut(), fields.as_object()) {
        data.extend(fields.clone());
    }
    data
}

/// The release pull request #`number` of `acme/shop`'s `version`, whose note came from `note`.
pub fn release_pull_request_opened(
    id: &str,
    version: &str,
    number: u64,
    note: &Value,
    time: &str,
) -> LoggedEvent {
    event(
        id,
        "release_pull_request.opened",
        time,
        &release(
            "acme/shop",
            version,
            &json!({
                "runId": "rr", "pullRequest": number,
                "url": format!("https://github.com/acme/shop/pull/{number}"), "note": note,
            }),
        ),
    )
}

pub fn release_published(id: &str, version: &str, time: &str) -> LoggedEvent {
    event(
        id,
        "release.published",
        time,
        &release(
            "acme/shop",
            version,
            &json!({"url": format!("https://github.com/acme/shop/releases/tag/v{version}")}),
        ),
    )
}

pub fn milestone_stuck(id: &str, milestone: &str, reason: &str, time: &str) -> LoggedEvent {
    event(
        id,
        "milestone.stuck",
        time,
        &json!({"forge": "github", "repository": "acme/shop", "milestone": milestone, "reason": reason}),
    )
}

/// An operator configuration with one project, `shop`, of two GitHub repositories, and one
/// project, `blog`, of one.
pub fn config(state_dir: &std::path::Path) -> domain::config::OperatorConfig {
    serde_json::from_value(json!({
        "forges": {
            "github": {"kind": "github", "app_id": 1, "private_key_file": "/k.pem"},
        },
        "projects": [
            {
                "name": "shop",
                "repositories": [
                    {"forge": "github", "path": "acme/shop", "concurrency": 2, "auto_merge": true},
                    {"forge": "github", "path": "acme/billing", "auto_release": {"enabled": true, "grace": "1h"}},
                ],
            },
            {"name": "blog", "repositories": [{"forge": "github", "path": "acme/blog"}]},
        ],
        "roles": {
            "spec_check": {"model": "m"},
            "author": {"model": "m"},
            "reviewer": {"model": "m"},
        },
        "budgets": {"per_ticket": 10.0, "attempts": 3, "per_milestone": 50.0},
        "state_dir": state_dir,
        "database": {"url": "postgres://fournil@localhost/fournil"},
    }))
    .unwrap()
}

/// A manifest of `run` on `acme/shop`#1, its engine's session `session`, whose agent could
/// read `mirrors`.
pub fn manifest(run: &str, session: Option<&str>, mirrors: &[RepoRef]) -> Manifest {
    let mirrors: Vec<Value> = mirrors
        .iter()
        .map(|repo| json!({"repo": repo, "head": "abc123"}))
        .collect();
    serde_json::from_value(json!({
        "run": run,
        "ticket": {"repo": {"forge": "github", "path": "acme/shop"}, "issue": 1},
        "role": "author",
        "model": "claude-opus-5-5",
        "base": "abc123",
        "mirrors": mirrors,
        "session": session,
        "cost": 0.0,
        "started_at": "2026-12-13T10:00:00Z",
        "ended_at": null,
        "end": null,
        "bundle": null,
    }))
    .unwrap()
}

/// A signed-in account with no role, proven by an API token, checked again in an hour.
pub fn caller() -> Caller {
    Caller {
        user: store_postgres::accounts::User {
            id: uuid::Uuid::nil(),
            email: "ada@acme.example".into(),
            password_hash: None,
            instance_role: None,
            active: true,
            session_epoch: 0,
            created_at: jiff::Timestamp::UNIX_EPOCH,
        },
        session: None,
        until: jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1),
        workspace: None,
    }
}
