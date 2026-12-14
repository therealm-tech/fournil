use serde_json::json;

use super::*;
use crate::testing::{about, event, releaser_ended, run_ended, run_started};

const AT: &str = "2026-12-13T12:00:00Z";

fn index(events: Vec<LoggedEvent>) -> EventIndex {
    let mut index = EventIndex::default();
    index.extend(events, AT.parse().unwrap());
    index
}

#[test]
fn holds_a_run_with_a_start_and_no_end_as_active() {
    let events = vec![run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z")];

    let index = index(events);

    assert!(index.run("r1").unwrap().is_active());
}

#[test]
fn keeps_the_last_end_recorded_for_a_run() {
    let events = vec![
        run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
        run_ended("e2", "r1", 1, "interrupted", 0.0, "2026-12-13T10:10:00Z"),
        run_ended("e3", "r1", 1, "finished", 1.5, "2026-12-13T10:20:00Z"),
    ];

    let index = index(events);

    assert_eq!(index.run("r1").unwrap().cost(), (1.5, true));
}

#[test]
fn takes_a_run_from_its_end_alone_when_its_start_is_missing() {
    let events = vec![run_ended(
        "e1",
        "r1",
        1,
        "finished",
        0.5,
        "2026-12-13T10:20:00Z",
    )];

    let index = index(events);

    let run = index.run("r1").unwrap();
    assert_eq!(run.started_at, "2026-12-13T10:00:00Z".parse().unwrap());
    assert_eq!(run.role, "author");
}

#[test]
fn skips_an_event_whose_id_it_indexed_already() {
    let events = vec![
        run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
        run_started("e1", "r1", 1, "author", "2026-12-13T10:00:00Z"),
    ];

    let index = index(events);

    assert_eq!(index.events().len(), 1);
}

#[test]
fn remembers_what_a_ticket_went_through() {
    let events = vec![
        event(
            "e1",
            "questions.posted",
            "2026-12-13T10:00:00Z",
            &about(
                "acme/shop",
                1,
                &json!({"runId": "r1", "questions": ["Which currency?"]}),
            ),
        ),
        event(
            "e2",
            "pull_request.opened",
            "2026-12-13T11:00:00Z",
            &about(
                "acme/shop",
                1,
                &json!({"runId": "r2", "pullRequest": 7, "url": "https://github.com/acme/shop/pull/7"}),
            ),
        ),
    ];

    let index = index(events);

    let history = index
        .ticket(&TicketId {
            repo: RepoRef::new("github", "acme/shop"),
            issue: domain::ticket::IssueNumber(1),
        })
        .unwrap();
    assert!(history.needed_a_person);
    assert_eq!(history.pull_request, Some(7));
    assert_eq!(
        history.questions.as_ref().map(|q| q.0.clone()),
        Some(vec!["Which currency?".to_owned()])
    );
}

#[test]
fn hands_a_message_the_runs_that_read_it() {
    let events = vec![
        event(
            "m1",
            "message.posted",
            "2026-12-13T10:00:00Z",
            &about(
                "acme/shop",
                1,
                &json!({"project": "shop", "runId": "r1", "role": "author", "milestone": "1.2.0", "text": "currency is required"}),
            ),
        ),
        event(
            "e2",
            "message.read",
            "2026-12-13T10:05:00Z",
            &about(
                "acme/billing",
                2,
                &json!({"project": "shop", "runId": "r2", "role": "author", "messageIds": ["m1"]}),
            ),
        ),
    ];

    let index = index(events);

    let reads = index.reads("m1");
    assert_eq!(reads.len(), 1);
    assert_eq!(reads[0].run_id, "r2");
}

#[test]
fn counts_an_attempt_ended_by_commits_and_not_one_ended_by_questions() {
    let done = run_ended("e1", "r1", 1, "finished", 1.0, AT);
    let mut asked = done.clone();
    asked.data["outcome"] = json!("needs_input");
    let events = vec![done, {
        asked.id = "e2".into();
        asked.data["runId"] = json!("r2");
        asked.run_id = Some("r2".into());
        asked
    }];

    let index = index(events);

    let ends = [
        index.run("r1").unwrap().ends_an_attempt(),
        index.run("r2").unwrap().ends_an_attempt(),
    ];
    assert_eq!(ends, [true, false]);
}

#[test]
fn takes_a_releaser_run_as_one_of_no_ticket_making_its_version() {
    let events = vec![releaser_ended("e1", "r1", "1.2.0", 0.25)];

    let index = index(events);

    let run = index.run("r1").unwrap();
    assert_eq!(run.ticket, None);
    assert_eq!(run.release_version.as_deref(), Some("1.2.0"));
}
