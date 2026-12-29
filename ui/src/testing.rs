//! Events and settings the tests build their scenarios from.

use domain::repo::RepoRef;
use domain::repository::{RepositorySettings, Usage};
use domain::run::Manifest;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::access::Caller;
use crate::index::LoggedEvent;
use crate::view::{Attached, Scope, ScopeProject};

/// One document of the log, as the writer appends it.
pub fn document(id: &str, kind: &str, time: &str, data: &Value) -> Value {
    json!({
        "specversion": "1.0",
        "id": id,
        "source": "/fournil/scheduler",
        "type": format!("tech.therealm.fournil.{kind}"),
        "subject": "ticket/github.com:acme/shop#1",
        "time": time,
        "correlationid": "c",
        "causationid": "c",
        "datacontenttype": "application/json",
        "data": data,
    })
}

pub fn event(id: &str, kind: &str, time: &str, data: &Value) -> LoggedEvent {
    LoggedEvent::parse(document(id, kind, time, data)).unwrap()
}

/// The `data` of an event about issue `issue` of `repository` on GitHub, with
/// `fields` added.
pub fn about(repository: &str, issue: u64, fields: &Value) -> Value {
    let mut data = json!({"forge": "github.com", "repository": repository, "issue": issue});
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
                "runId": run, "role": "author", "end": end,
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
                "runId": run, "role": "author", "end": "finished",
                "outcome": "done", "costUsd": null, "tokens": tokens, "costComplete": true,
                "startedAt": "2026-12-13T10:00:00Z", "endedAt": time,
            }),
        ),
    )
}

/// The project of the test seats' workspace.
pub const PROJECT: Uuid = Uuid::from_u128(0xac);

/// The repositories of the test seats' workspace, `acme/shop`, `acme/billing` and `acme/blog` on
/// GitHub, managed since ever in its project `shop`.
pub fn scope() -> Scope {
    let mut scope = Scope::of(Uuid::nil());
    for (path, concurrency) in [("acme/shop", 2), ("acme/billing", 1), ("acme/blog", 1)] {
        let repo = RepoRef::new("github.com", path);
        scope.add(repo.clone(), jiff::Timestamp::MIN, None);
        scope.attach(
            repo,
            Attached {
                connection: Uuid::nil(),
                usage: Usage::Managed,
                settings: RepositorySettings {
                    concurrency: concurrency.try_into().unwrap(),
                    priority_labels: vec!["P0".into(), "P1".into()],
                    ..RepositorySettings::default()
                },
            },
        );
    }
    scope.projects = vec![ScopeProject {
        id: PROJECT,
        name: "shop".into(),
        is_default: true,
        repositories: scope.attached().map(|(repo, _)| repo.clone()).collect(),
    }];
    scope
}

/// An operator configuration.
pub fn config(state_dir: &std::path::Path) -> domain::config::OperatorConfig {
    serde_json::from_value(json!({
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
        "ticket": {"repo": {"forge": "github.com", "path": "acme/shop"}, "issue": 1},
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
            id: Uuid::nil(),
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
        creates_tickets: false,
    }
}
