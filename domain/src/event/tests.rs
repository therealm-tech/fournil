use std::path::Path;

use serde_json::json;

use super::*;
use crate::lifecycle::{Next, Trigger};
use crate::repo::RepoRef;
use crate::run::RunId;
use crate::ticket::{IssueNumber, TicketId, TicketState};

fn ticket() -> TicketId {
    TicketId {
        repo: RepoRef::new("github", "acme/shop"),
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
            "subject": "ticket/github:acme/shop#42",
            "time": "2026-12-13T10:00:00Z",
            "correlationid": "0193c1ef-f2d0-7a44-8c11-5b9e0d3a2e18",
            "causationid": "0193c1ef-f2d0-7a44-8c11-5b9e0d3a2e18",
            "datacontenttype": "application/json",
            "data": {
                "forge": "github",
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
fn names_a_branch_pushed_for_a_release_by_its_branch() {
    let kind = EventKind::from(BranchPushed {
        repository: (&RepoRef::new("github", "acme/shop")).into(),
        issue: None,
        run_id: None,
        branch: "fournil/release-1.2.0".into(),
        tip: "abc".into(),
    });

    let subject = kind.subject();

    assert_eq!(subject, "branch/github:acme/shop@fournil/release-1.2.0");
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
    let kinds: [EventKind; 4] = [
        escalated().into(),
        DailyBudgetExceeded {
            day: "2026-12-13".parse().unwrap(),
            spent_usd: 10.0,
            limit_usd: 10.0,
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

    assert_eq!(attention, [true, true, false, false]);
}
