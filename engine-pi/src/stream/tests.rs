use domain::outcome::ReviewComment;
use domain::release::{NoteLine, NoteSection, ReleaseNote, SectionKind};
use serde_json::json;

use super::*;

/// A real `pi --mode json` stream: an author that runs `ls`, then ends with `done`.
const AUTHOR_DONE: &str = include_str!("../../tests/fixtures/author-done.jsonl");

fn reader(role: Role) -> PiReader {
    PiReader::new(role, true)
}

fn priced(tokens: u64, cost: f64) -> Usage {
    Usage {
        tokens: Tokens(tokens),
        cost: Some(Usd(cost)),
    }
}

fn read_all(reader: &mut PiReader, lines: &[String]) -> Vec<EngineEvent> {
    lines
        .iter()
        .filter_map(|line| reader.read_line(line).unwrap())
        .collect()
}

fn session() -> String {
    json!({"type": "session", "version": 3, "id": "r1", "cwd": "/runs/r1/workspace"}).to_string()
}

fn assistant(text: &str, stop_reason: &str, cost: f64) -> String {
    json!({"type": "message_end", "message": {
        "role": "assistant",
        "content": [{"type": "text", "text": text}],
        "usage": {"input": 90, "output": 10, "cost": {"total": cost}},
        "stopReason": stop_reason,
    }})
    .to_string()
}

fn settled(aborted: bool) -> String {
    json!({"type": "agent_settled", "aborted": aborted}).to_string()
}

/// The event a run of `role` ends with, after `session`, a final message of `text` and
/// `agent_settled`.
fn ending(role: Role, text: &str) -> PortResult<Option<EngineEvent>> {
    let mut reader = reader(role);
    read_all(&mut reader, &[session(), assistant(text, "stop", 0.25)]);
    reader.read_line(&settled(false))
}

fn fenced(outcome: &serde_json::Value) -> String {
    format!("Done.\n\n```json\n{outcome}\n```")
}

#[test]
fn reads_a_recorded_run_to_its_outcome_and_usage() {
    let mut reader = reader(Role::Author);
    let lines: Vec<String> = AUTHOR_DONE.lines().map(str::to_owned).collect();

    let events = read_all(&mut reader, &lines);

    assert_eq!(
        events,
        [
            EngineEvent::SessionStarted {
                session: SessionId("r1".into())
            },
            EngineEvent::Activity {
                summary: "Let me look at the tests.".into()
            },
            EngineEvent::Used {
                usage: priced(1240, 0.0042)
            },
            EngineEvent::Activity {
                summary: "bash: ls".into()
            },
            EngineEvent::Activity {
                summary: "The flag is in place.".into()
            },
            EngineEvent::Used {
                usage: priced(1240 + 1560, 0.0042 + 0.0054)
            },
            EngineEvent::Finished {
                outcome: Outcome::Author(AuthorOutcome::Done {
                    summary: "Adds the --json flag.".into()
                }),
                session: SessionId("r1".into()),
                usage: priced(1240 + 1560, 0.0042 + 0.0054),
            },
        ]
    );
}

#[test]
fn sums_the_usage_of_every_message_and_compaction() {
    let mut reader = reader(Role::SpecCheck);
    let tool_result = json!({"type": "message_end", "message": {
        "role": "toolResult", "content": [],
        "usage": {"input": 5, "cacheRead": 7, "cacheWrite": 11, "cost": {"total": 0.125}},
    }})
    .to_string();
    let compaction = json!({"type": "compaction_end", "result": {
        "summary": "…", "usage": {"input": 200, "output": 30, "cost": {"total": 0.0625}},
    }})
    .to_string();
    read_all(
        &mut reader,
        &[
            session(),
            assistant("Reading.", "toolUse", 0.25),
            tool_result,
            compaction,
            assistant(&fenced(&json!({"outcome": "ready"})), "stop", 0.5),
        ],
    );

    let event = reader.read_line(&settled(false)).unwrap();

    assert!(matches!(
        event,
        Some(EngineEvent::Finished { usage, .. }) if usage == priced(100 + 23 + 230 + 100, 0.9375)
    ));
}

#[test]
fn reports_what_the_run_used_so_far_after_each_message() {
    let mut reader = reader(Role::Author);
    read_all(
        &mut reader,
        &[session(), assistant("Reading.", "toolUse", 0.25)],
    );

    let event = reader.read_line(&assistant("Editing.", "toolUse", 0.25));

    assert_eq!(
        event.unwrap(),
        Some(EngineEvent::Used {
            usage: priced(200, 0.5)
        })
    );
}

#[test]
fn counts_no_cost_for_a_model_with_no_price() {
    let mut reader = PiReader::new(Role::Author, false);

    let event = reader.read_line(&assistant("Reading.", "toolUse", 0.0));

    assert_eq!(
        event.unwrap(),
        Some(EngineEvent::Used {
            usage: Usage {
                tokens: Tokens(100),
                cost: None
            }
        })
    );
}

#[test]
fn reads_the_session_from_the_header() {
    let event = reader(Role::Author).read_line(&session());

    assert_eq!(
        event.unwrap(),
        Some(EngineEvent::SessionStarted {
            session: SessionId("r1".into())
        })
    );
}

fn text_end(text: &str) -> String {
    json!({"type": "message_update", "assistantMessageEvent": {
        "type": "text_end", "contentIndex": 0, "content": text,
    }})
    .to_string()
}

#[test]
fn summarizes_what_the_agent_says_by_its_first_line() {
    let event =
        reader(Role::Author).read_line(&text_end("\nLet me run the tests.\nThen fix them."));

    assert_eq!(
        event.unwrap(),
        Some(EngineEvent::Activity {
            summary: "Let me run the tests.".into()
        })
    );
}

#[test]
fn summarizes_a_tool_call_by_what_it_runs_on() {
    let line = json!({"type": "tool_execution_start", "toolCallId": "t1", "toolName": "bash",
        "args": {"command": "cargo test\necho done"}});

    let event = reader(Role::Author).read_line(&line.to_string());

    assert_eq!(
        event.unwrap(),
        Some(EngineEvent::Activity {
            summary: "bash: cargo test".into()
        })
    );
}

#[test]
fn shortens_a_long_activity() {
    let line = text_end(&"é".repeat(500));

    let event = reader(Role::Author).read_line(&line).unwrap();

    let Some(EngineEvent::Activity { summary }) = event else {
        panic!("no activity: {event:?}");
    };
    assert_eq!(summary.chars().count(), SUMMARY_CHARS + 1);
}

#[test]
fn reads_a_spec_checks_questions() {
    let text = fenced(&json!({"outcome": "needs_input", "questions": ["Which currency?"]}));

    let event = ending(Role::SpecCheck, &text).unwrap();

    assert!(matches!(
        event,
        Some(EngineEvent::Finished {
            outcome: Outcome::SpecCheck(SpecCheckOutcome::NeedsInput { questions }),
            ..
        }) if questions == ["Which currency?"]
    ));
}

#[test]
fn reads_a_releasers_note() {
    let text = fenced(&json!({"outcome": "done", "note": {"sections": [
        {"section": "features", "lines": [{"text": "Carts", "pull_requests": [8, 9]}]},
    ]}}));

    let event = ending(Role::Releaser, &text).unwrap();

    let Some(EngineEvent::Finished {
        outcome: Outcome::Releaser(ReleaserOutcome::Done { note }),
        ..
    }) = event
    else {
        panic!("no note: {event:?}");
    };
    assert_eq!(
        note,
        ReleaseNote {
            sections: vec![NoteSection {
                section: SectionKind::Features,
                lines: vec![NoteLine {
                    text: "Carts".into(),
                    pull_requests: vec![8, 9],
                }],
            }],
        }
    );
}

#[test]
fn reads_a_reviewers_comments_with_or_without_a_location() {
    let text = fenced(&json!({"outcome": "request_changes", "comments": [
        {"path": "src/lib.rs", "line": 12, "body": "Handle the error."},
        {"body": "Add a test."},
    ]}));

    let event = ending(Role::Reviewer, &text).unwrap();

    let Some(EngineEvent::Finished {
        outcome: Outcome::Reviewer(Verdict::RequestChanges { comments }),
        ..
    }) = event
    else {
        panic!("no verdict: {event:?}");
    };
    assert_eq!(
        comments,
        [
            ReviewComment {
                path: Some("src/lib.rs".into()),
                line: Some(12),
                body: "Handle the error.".into()
            },
            ReviewComment {
                path: None,
                line: None,
                body: "Add a test.".into()
            },
        ]
    );
}

#[test]
fn reads_the_last_json_fence_of_the_message() {
    let text = "```json\n{\"outcome\": \"needs_input\", \"questions\": [\"x\"]}\n```\n\
                On second thought:\n\n````json\n{\"outcome\": \"ready\"}\n````";

    let event = ending(Role::SpecCheck, text).unwrap();

    assert!(matches!(
        event,
        Some(EngineEvent::Finished {
            outcome: Outcome::SpecCheck(SpecCheckOutcome::Ready),
            ..
        })
    ));
}

#[test]
fn reads_an_outcome_given_without_a_fence() {
    let event = ending(Role::SpecCheck, "{\"outcome\": \"ready\"}").unwrap();

    assert!(matches!(
        event,
        Some(EngineEvent::Finished {
            outcome: Outcome::SpecCheck(SpecCheckOutcome::Ready),
            ..
        })
    ));
}

#[test]
fn refuses_an_outcome_missing_the_field_it_needs() {
    let event = ending(Role::Author, &fenced(&json!({"outcome": "done"})));

    assert!(matches!(event, Err(PortError::Other(_))));
}

#[test]
fn refuses_an_outcome_of_another_role() {
    let event = ending(Role::Author, &fenced(&json!({"outcome": "approve"})));

    assert!(matches!(event, Err(PortError::Other(_))));
}

#[test]
fn refuses_a_last_message_without_an_outcome() {
    let event = ending(Role::Author, "All done.");

    assert!(matches!(event, Err(PortError::Other(_))));
}

#[test]
fn reports_an_aborted_run_though_pi_exits_with_success() {
    let mut reader = reader(Role::Author);
    read_all(
        &mut reader,
        &[
            session(),
            assistant(
                &fenced(&json!({"outcome": "flaky", "reason": "…"})),
                "stop",
                0.25,
            ),
        ],
    );

    let event = reader.read_line(&settled(true)).unwrap();

    assert!(matches!(
        event,
        Some(EngineEvent::Stopped { reason: StopReason::Error(reason), .. })
            if reason == "the run was aborted"
    ));
}

#[test]
fn reports_a_last_message_that_stopped_on_an_error() {
    let mut reader = reader(Role::Author);
    let failed = json!({"type": "message_end", "message": {
        "role": "assistant", "content": [], "stopReason": "error",
        "errorMessage": "401 invalid x-api-key",
    }});
    read_all(&mut reader, &[session(), failed.to_string()]);

    let event = reader.read_line(&settled(false)).unwrap();

    assert_eq!(
        event,
        Some(EngineEvent::Stopped {
            reason: StopReason::Error("401 invalid x-api-key".into()),
            session: Some(SessionId("r1".into())),
            usage: Usage::default(),
        })
    );
}

#[test]
fn reports_a_last_message_cut_at_the_output_limit() {
    let mut reader = reader(Role::Author);
    read_all(
        &mut reader,
        &[session(), assistant("```json\n{\"outc", "length", 0.25)],
    );

    let event = reader.read_line(&settled(false)).unwrap();

    assert!(matches!(
        event,
        Some(EngineEvent::Stopped { reason: StopReason::Error(reason), .. })
            if reason == "the model reached its output limit"
    ));
}

#[test]
fn ignores_a_line_that_is_not_json() {
    let event = reader(Role::Author).read_line("Warning: something");

    assert_eq!(event.unwrap(), None);
}
