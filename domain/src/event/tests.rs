use std::path::Path;

use serde_json::json;

use super::*;
use crate::budget::{Tokens, Usage};
use crate::lifecycle::{Next, Trigger};
use crate::outcome::{AuthorOutcome, Outcome, Role, SpecCheckOutcome, Verdict};
use crate::repo::RepoRef;
use crate::run::{Charge, CommitId, Manifest, Model, RunEnd, RunId, Usd};
use crate::ticket::{IssueNumber, TicketId, TicketState};

fn ticket() -> TicketId {
    TicketId {
        repo: RepoRef::new("github.com", "acme/shop"),
        issue: IssueNumber(42),
    }
}

fn cause() -> Cause {
    Cause {
        correlation_id: "0193c1ef-f2d0-7a44-8c11-5b9e0d3a2e18".into(),
        causation_id: "0193c1ef-f2d0-7a44-8c11-5b9e0d3a2e18".into(),
        traceparent: None,
    }
}

fn stored(kind: impl Into<EventKind>) -> Event {
    NewEvent::new(
        Source::Scheduler,
        "2026-12-13T10:00:00Z".parse().unwrap(),
        &cause(),
        kind,
    )
    .stored(EventId(
        "0193c1f0-5c2a-7b1e-9d4f-3a8e2c1b7f60".parse().unwrap(),
    ))
}

fn escalated() -> TicketEscalated {
    TicketEscalated {
        ticket: (&ticket()).into(),
        run_id: None,
        reason: "attempts spent".into(),
    }
}

fn fixture(type_name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/events")
        .join(format!("{type_name}.json"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn serializes_as_one_cloudevents_document_in_structured_json() {
    let event = stored(escalated());

    let json = serde_json::to_value(&event).unwrap();

    assert_eq!(
        json,
        json!({
            "specversion": "1.0",
            "id": "0193c1f0-5c2a-7b1e-9d4f-3a8e2c1b7f60",
            "source": "/fournil/scheduler",
            "type": "tech.therealm.fournil.ticket.escalated",
            "subject": "ticket/github.com:acme/shop#42",
            "time": "2026-12-13T10:00:00Z",
            "correlationid": "0193c1ef-f2d0-7a44-8c11-5b9e0d3a2e18",
            "causationid": "0193c1ef-f2d0-7a44-8c11-5b9e0d3a2e18",
            "datacontenttype": "application/json",
            "data": {
                "forge": "github.com",
                "repository": "acme/shop",
                "issue": 42,
                "runId": null,
                "reason": "attempts spent",
            },
        })
    );
}

#[test]
fn copies_the_trace_context_it_was_created_in() {
    let traceparent = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let mut event = stored(escalated());
    event.cause.traceparent = Some(traceparent.into());

    let json = serde_json::to_value(&event).unwrap();

    assert_eq!(json["traceparent"], traceparent);
}

#[test]
fn reads_back_what_it_wrote() {
    let event = stored(TicketMoved::new(
        &ticket(),
        Some(&RunId("0193c1f0-0000-7000-8000-000000000000".into())),
        7,
        TicketState::Review,
        Trigger::Approved { auto_merge: true },
        Next::To(TicketState::Merging),
    ));
    let line = serde_json::to_string(&event).unwrap();

    let back: Event = serde_json::from_str(&line).unwrap();

    assert_eq!(back, event);
}

#[test]
fn reads_a_type_it_does_not_know_as_unknown_keeping_its_data() {
    let line = fixture("tech.therealm.fournil.ticket.escalated")
        .replace("ticket.escalated", "ticket.teleported");

    let event: Event = serde_json::from_str(&line).unwrap();

    assert_eq!(event.type_name(), "tech.therealm.fournil.ticket.teleported");
    assert!(
        matches!(&event.payload, Payload::Unknown { data, .. } if data["reason"] == "attempts spent"),
        "{event:?}"
    );
}

#[test]
fn refuses_the_data_of_a_known_type_that_does_not_match_it() {
    let line = fixture("tech.therealm.fournil.ticket.escalated").replace("\"reason\"", "\"why\"");

    let event = serde_json::from_str::<Event>(&line);

    assert!(event.is_err(), "{event:?}");
}

#[test]
fn ignores_attributes_and_fields_it_does_not_know() {
    let mut json: serde_json::Value =
        serde_json::from_str(&fixture("tech.therealm.fournil.ticket.escalated")).unwrap();
    json["dataschema"] = json!("https://example.com/schema.json");
    json["data"]["severity"] = json!("high");

    let event: Event = serde_json::from_value(json).unwrap();

    assert_eq!(event.payload, Payload::Known(escalated().into()));
}

#[test]
fn every_type_has_a_contract_fixture_that_still_reads_as_that_type() {
    for type_name in EventKind::TYPES {
        let line = fixture(type_name);

        let event: Event = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("{type_name} no longer reads: {e}"));

        assert!(
            matches!(&event.payload, Payload::Known(kind) if kind.type_name() == *type_name),
            "{type_name} reads as {event:?}"
        );
    }
}

#[test]
fn every_contract_fixture_names_the_subject_its_data_gives() {
    for type_name in EventKind::TYPES {
        let event: Event = serde_json::from_str(&fixture(type_name)).unwrap();
        let Payload::Known(kind) = &event.payload else {
            panic!("{type_name} reads as unknown");
        };

        let subject = kind.subject();

        assert_eq!(subject, event.subject, "{type_name}");
    }
}

#[test]
fn names_every_type_in_reverse_dns_with_an_entity_and_a_verb() {
    let malformed: Vec<_> = EventKind::TYPES
        .iter()
        .filter(|t| {
            let Some(rest) = t.strip_prefix("tech.therealm.fournil.") else {
                return true;
            };
            let parts: Vec<_> = rest.split('.').collect();
            parts.len() != 2
                || t.chars()
                    .any(|c| !(c.is_ascii_lowercase() || c == '.' || c == '_'))
        })
        .collect();

    assert!(malformed.is_empty(), "{malformed:?}");
}

#[test]
fn versions_a_ticket_above_its_observation_for_each_move_in_the_tick() {
    let taken_at: jiff::Timestamp = "2026-12-13T10:00:00Z".parse().unwrap();
    let next_tick: jiff::Timestamp = "2026-12-13T10:00:01Z".parse().unwrap();

    let versions = [
        ticket_version(taken_at, 0),
        ticket_version(taken_at, 1),
        ticket_version(taken_at, 2),
        ticket_version(next_tick, 0),
    ];

    assert!(versions.is_sorted_by(|a, b| a < b), "{versions:?}");
}

#[test]
fn only_what_a_person_must_act_on_needs_attention() {
    let ticket: Ticket = (&ticket()).into();
    let kinds: [EventKind; 5] = [
        escalated().into(),
        TicketStuck {
            ticket: ticket.clone(),
            blocked_since: "2026-12-06T09:30:00Z".parse().unwrap(),
            waits_on: vec![],
        }
        .into(),
        DailyBudgetExceeded {
            day: "2026-12-13".parse().unwrap(),
            workspace_id: uuid::Uuid::nil(),
            budget_id: uuid::Uuid::nil(),
            budget_name: "small".into(),
            spending: Spending {
                spent_usd: Usd(10.0),
                limit_usd: Usd(10.0),
            },
        }
        .into(),
        AutoMergeEnabled {
            ticket: ticket.clone(),
            pull_request: 7,
        }
        .into(),
        CiRestarted {
            ticket,
            pull_request: 7,
        }
        .into(),
    ];

    let attention = kinds.map(|k| k.needs_attention());

    assert_eq!(attention, [true, true, true, false, false]);
}

fn manifest(end: Option<RunEnd>) -> Manifest {
    Manifest {
        run: RunId("0193c1f0-0000-7000-8000-000000000000".into()),
        ticket: ticket(),
        role: Role::Author,
        charge: Some(Charge {
            workspace: "0193c1e0-0000-7000-8000-00000000a0a0".parse().unwrap(),
            profile: None,
            budget: None,
        }),
        model: Model("claude-opus-5-5".into()),
        base: CommitId("base".into()),
        mirrors: vec![],
        session: None,
        usage: Usage {
            tokens: Tokens(412_000),
            cost: Some(Usd(1.375)),
        },
        started_at: "2026-12-13T10:00:00Z".parse().unwrap(),
        ended_at: end
            .as_ref()
            .map(|_| "2026-12-13T10:24:31Z".parse().unwrap()),
        end,
        bundle: None,
        reviewed: None,
        broker_projects: Vec::new(),
    }
}

#[test]
fn ends_a_finished_run_with_the_name_of_its_outcome_and_its_whole_cost() {
    let run = manifest(Some(RunEnd::Finished {
        outcome: Outcome::Author(AuthorOutcome::Done {
            summary: "added the cart".into(),
        }),
    }));

    let ended = RunEnded::new(&run);

    let fixture: Event = serde_json::from_str(&fixture("tech.therealm.fournil.run.ended")).unwrap();
    assert_eq!(fixture.payload, Payload::Known(ended.into()));
}

#[test]
fn ends_a_run_left_without_an_end_as_interrupted_with_a_partial_cost() {
    let run = manifest(None);

    let ended = RunEnded::new(&run);

    assert_eq!(
        (
            ended.end.as_str(),
            ended.outcome,
            ended.cost_complete,
            ended.ended_at
        ),
        ("interrupted", None, false, None)
    );
}

#[test]
fn counts_the_cost_of_every_run_that_ended_as_complete() {
    let ends = [
        RunEnd::BudgetSpent,
        RunEnd::Cancelled,
        RunEnd::Crashed {
            reason: "the engine exited".into(),
        },
        RunEnd::ToolsUnavailable {
            reason: "fournil-prepare failed".into(),
        },
    ];

    let complete = ends.map(|end| {
        let ended = RunEnded::new(&manifest(Some(end)));
        (ended.end, ended.cost_complete)
    });

    assert_eq!(
        complete,
        [
            ("budget_spent".to_owned(), true),
            ("cancelled".to_owned(), true),
            ("crashed".to_owned(), true),
            ("tools_unavailable".to_owned(), true),
        ]
    );
}

#[test]
fn ends_a_run_with_no_price_with_its_tokens_and_no_cost() {
    let mut run = manifest(Some(RunEnd::BudgetSpent));
    run.usage.cost = None;

    let ended = RunEnded::new(&run);

    assert_eq!((ended.cost_usd, ended.tokens), (None, 412_000));
}

#[test]
fn reads_a_run_end_written_before_runs_counted_tokens() {
    let mut data = serde_json::to_value(RunEnded::new(&manifest(None))).unwrap();
    data.as_object_mut().unwrap().remove("tokens");

    let ended: RunEnded = serde_json::from_value(data).unwrap();

    assert_eq!((ended.cost_usd, ended.tokens), (Some(1.375), 0));
}

#[test]
fn reads_a_message_recorded_with_one_project() {
    let line = fixture("tech.therealm.fournil.message.posted").replace(
        r#""projects": ["shop", "payments"]"#,
        r#""project": "shop""#,
    );

    let event: Event = serde_json::from_str(&line).unwrap();

    assert!(matches!(
        event.payload,
        Payload::Known(EventKind::MessagePosted(posted)) if posted.projects == ["shop"]
    ));
}

#[test]
fn names_each_outcome_as_the_engine_returns_it() {
    let outcomes = [
        Outcome::SpecCheck(SpecCheckOutcome::Ready),
        Outcome::Author(AuthorOutcome::NeedsInput { questions: vec![] }),
        Outcome::Author(AuthorOutcome::NothingToDo { reason: "x".into() }),
        Outcome::Reviewer(Verdict::RequestChanges { comments: vec![] }),
    ];

    let names = outcomes.each_ref().map(outcome_name);

    assert_eq!(
        names,
        ["ready", "needs_input", "nothing_to_do", "request_changes"]
    );
}
