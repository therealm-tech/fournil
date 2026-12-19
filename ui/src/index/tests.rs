use serde_json::json;

use super::*;
use crate::testing::{
    about, event, milestone_stuck, release_published, release_pull_request_opened, releaser_ended,
    run_ended, run_started,
};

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

    assert_eq!(
        index.run("r1").unwrap().cost(),
        RunCost {
            usd: Some(1.5),
            tokens: 0,
            complete: true
        }
    );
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

fn shop() -> RepoRef {
    RepoRef::new("github", "acme/shop")
}

#[test]
fn keeps_a_release_pull_request_with_where_its_note_comes_from() {
    let note = json!({"source": "titles", "reason": "the note cites #41"});
    let events = vec![release_pull_request_opened("e1", "1.2.0", 9, &note, AT)];

    let index = index(events);

    let pull_request = index
        .release(&shop(), "1.2.0")
        .and_then(|r| r.pull_request.clone())
        .unwrap();
    assert_eq!(pull_request.number, 9);
    assert_eq!(
        pull_request.note,
        Some(NoteSource::Titles(Some("the note cites #41".into())))
    );
}

#[test]
fn knows_nothing_of_the_note_of_an_event_that_does_not_say() {
    let events = vec![release_pull_request_opened(
        "e1",
        "1.2.0",
        9,
        &json!(null),
        AT,
    )];

    let index = index(events);

    let note = index
        .release(&shop(), "1.2.0")
        .and_then(|r| r.pull_request.as_ref())
        .map(|p| p.note.clone());
    assert_eq!(note, Some(None));
}

#[test]
fn remembers_a_release_published_and_one_stuck() {
    let events = vec![
        release_published("e1", "1.1.0", AT),
        milestone_stuck(
            "e2",
            "1.2.0",
            "the release pull request was closed unmerged",
            AT,
        ),
    ];

    let index = index(events);

    let published = index
        .release(&shop(), "1.1.0")
        .and_then(|r| r.published.clone());
    let stuck = index
        .release(&shop(), "1.2.0")
        .and_then(|r| r.stuck.clone());
    assert_eq!(
        published.map(|p| p.url).as_deref(),
        Some("https://github.com/acme/shop/releases/tag/v1.1.0")
    );
    assert_eq!(
        stuck.map(|(reason, _)| reason).as_deref(),
        Some("the release pull request was closed unmerged")
    );
}
