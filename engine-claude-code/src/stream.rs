//! The lines `claude -p --output-format stream-json` prints, one JSON object each, keyed by
//! `type`: fournil reads `system`/`init`, `assistant` and the final `result`.

use domain::budget::{Tokens, Usage};
use domain::outcome::{AuthorOutcome, Outcome, ReleaserOutcome, Role, SpecCheckOutcome, Verdict};
use domain::ports::engine::{EngineEvent, StopReason};
use domain::ports::{PortError, PortResult};
use domain::run::{SessionId, Usd};
use serde::Deserialize;
use serde_json::Value;
use tracing::debug;

/// The subtype of a result line whose run hit `--max-budget-usd`.
const BUDGET_SPENT: &str = "error_max_budget_usd";
/// The tool Claude Code answers `--json-schema` with: the outcome, not an activity.
const STRUCTURED_OUTPUT_TOOL: &str = "StructuredOutput";
const SUMMARY_CHARS: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum StreamError {
    #[error("unreadable result line: {0}")]
    Result(serde_json::Error),
    #[error("the result holds no session id")]
    NoSession,
    #[error("the run succeeded without a structured outcome")]
    NoOutcome,
    #[error("the outcome does not match the {role:?} schema: {source}")]
    Outcome {
        role: Role,
        source: serde_json::Error,
    },
}

impl From<StreamError> for PortError {
    fn from(error: StreamError) -> Self {
        Self::Other(Box::new(error))
    }
}

#[derive(Deserialize)]
struct ResultLine {
    subtype: String,
    #[serde(default)]
    is_error: bool,
    session_id: Option<String>,
    #[serde(default)]
    total_cost_usd: f64,
    result: Option<String>,
    #[serde(default)]
    errors: Vec<String>,
    structured_output: Option<Value>,
    /// What this process used, per model. `total_cost_usd` and `usage` cover the whole
    /// session, the runs it resumed included.
    model_usage_since_last_result: Option<std::collections::BTreeMap<String, ModelUsage>>,
    #[serde(default)]
    usage: SessionUsage,
}

#[derive(Deserialize)]
struct ModelUsage {
    #[serde(default, rename = "costUSD")]
    cost_usd: f64,
    #[serde(default, rename = "inputTokens")]
    input: u64,
    #[serde(default, rename = "outputTokens")]
    output: u64,
    #[serde(default, rename = "cacheReadInputTokens")]
    cache_read: u64,
    #[serde(default, rename = "cacheCreationInputTokens")]
    cache_write: u64,
}

#[derive(Deserialize, Default)]
struct SessionUsage {
    #[serde(default, rename = "input_tokens")]
    input: u64,
    #[serde(default, rename = "output_tokens")]
    output: u64,
    #[serde(default, rename = "cache_read_input_tokens")]
    cache_read: u64,
    #[serde(default, rename = "cache_creation_input_tokens")]
    cache_write: u64,
}

impl ResultLine {
    /// Every model Claude Code reaches has a price, so the usage always has a cost.
    fn usage(&self) -> Usage {
        let (tokens, cost) = self.model_usage_since_last_result.as_ref().map_or_else(
            || {
                let u = &self.usage;
                (
                    u.input + u.output + u.cache_read + u.cache_write,
                    self.total_cost_usd,
                )
            },
            |models| {
                models.values().fold((0, 0.0), |(tokens, cost), u| {
                    let used = u.input + u.output + u.cache_read + u.cache_write;
                    (tokens + used, cost + u.cost_usd)
                })
            },
        );
        Usage {
            tokens: Tokens(tokens),
            cost: Some(Usd(cost)),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        text: String,
    },
    ToolUse {
        name: String,
        #[serde(default)]
        input: Value,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    content: Vec<Block>,
}

pub fn read_line(role: Role, line: &str) -> PortResult<Option<EngineEvent>> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        debug!(line, "not a stream-json line");
        return Ok(None);
    };
    match value.get("type").and_then(Value::as_str) {
        Some("system") => Ok(session_started(&value)),
        Some("assistant") => Ok(activity(value)),
        Some("result") => finished(role, value).map(Some),
        _ => Ok(None),
    }
}

fn session_started(value: &Value) -> Option<EngineEvent> {
    if value.get("subtype").and_then(Value::as_str) != Some("init") {
        return None;
    }
    let session = value.get("session_id")?.as_str()?;
    Some(EngineEvent::SessionStarted {
        session: SessionId(session.to_owned()),
    })
}

fn activity(mut value: Value) -> Option<EngineEvent> {
    let message: Message = serde_json::from_value(value.get_mut("message")?.take()).ok()?;
    let parts: Vec<_> = message
        .content
        .into_iter()
        .filter_map(|block| match block {
            Block::Text { text } => text
                .lines()
                .find(|l| !l.trim().is_empty())
                .map(|l| truncate(l.trim())),
            Block::ToolUse { name, .. } if name == STRUCTURED_OUTPUT_TOOL => None,
            Block::ToolUse { name, input } => Some(tool_summary(&name, &input)),
            Block::Other => None,
        })
        .collect();
    (!parts.is_empty()).then(|| EngineEvent::Activity {
        summary: parts.join("; "),
    })
}

fn tool_summary(name: &str, input: &Value) -> String {
    let detail = ["command", "file_path", "pattern", "url"]
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .and_then(|d| d.lines().next());
    match detail {
        Some(detail) => truncate(&format!("{name}: {detail}")),
        None => name.to_owned(),
    }
}

fn truncate(text: &str) -> String {
    match text.char_indices().nth(SUMMARY_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn finished(role: Role, value: Value) -> PortResult<EngineEvent> {
    let result: ResultLine = serde_json::from_value(value).map_err(StreamError::Result)?;
    let usage = result.usage();
    let session = result.session_id.map(SessionId);
    if result.subtype == BUDGET_SPENT {
        return Ok(EngineEvent::Stopped {
            reason: StopReason::BudgetSpent,
            session,
            usage,
        });
    }
    if result.is_error {
        let reason = if result.errors.is_empty() {
            result.result.unwrap_or(result.subtype)
        } else {
            result.errors.join("; ")
        };
        return Ok(EngineEvent::Stopped {
            reason: StopReason::Error(reason),
            session,
            usage,
        });
    }
    let output = result
        .structured_output
        .and_then(|mut output| output.get_mut(crate::prompt::OUTCOME).map(Value::take))
        .ok_or(StreamError::NoOutcome)?;
    Ok(EngineEvent::Finished {
        outcome: outcome(role, output)?,
        session: session.ok_or(StreamError::NoSession)?,
        usage,
    })
}

fn outcome(role: Role, output: Value) -> Result<Outcome, StreamError> {
    let parsed = match role {
        Role::SpecCheck => {
            serde_json::from_value::<SpecCheckOutcome>(output).map(Outcome::SpecCheck)
        }
        Role::Author => serde_json::from_value::<AuthorOutcome>(output).map(Outcome::Author),
        Role::Reviewer => serde_json::from_value::<Verdict>(output).map(Outcome::Reviewer),
        Role::Releaser => serde_json::from_value::<ReleaserOutcome>(output).map(Outcome::Releaser),
    };
    parsed.map_err(|source| StreamError::Outcome { role, source })
}

#[cfg(test)]
mod tests {
    use domain::outcome::ReviewComment;
    use domain::release::{NoteLine, NoteSection, ReleaseNote, SectionKind};
    use serde_json::json;

    use super::*;

    fn result(fields: &Value) -> String {
        let mut line = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "session_id": "s1",
            "total_cost_usd": 0.25,
        });
        if let (Some(line), Some(fields)) = (line.as_object_mut(), fields.as_object()) {
            line.extend(fields.clone());
        }
        line.to_string()
    }

    #[test]
    fn reads_the_session_from_the_init_line() {
        let line = json!({"type": "system", "subtype": "init", "session_id": "s1", "tools": []});

        let event = read_line(Role::Author, &line.to_string());

        assert_eq!(
            event.unwrap(),
            Some(EngineEvent::SessionStarted {
                session: SessionId("s1".into())
            })
        );
    }

    #[test]
    fn ignores_the_other_system_lines() {
        let line = json!({"type": "system", "subtype": "hook_started", "session_id": "s1"});

        let event = read_line(Role::Author, &line.to_string());

        assert_eq!(event.unwrap(), None);
    }

    #[test]
    fn summarizes_what_the_assistant_says_and_runs() {
        let line = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "\nLet me run the tests.\nThen fix them."},
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cargo test\necho done"}},
            {"type": "tool_use", "id": "t2", "name": "TodoWrite", "input": {"todos": []}},
        ]}});

        let event = read_line(Role::Author, &line.to_string());

        assert_eq!(
            event.unwrap(),
            Some(EngineEvent::Activity {
                summary: "Let me run the tests.; Bash: cargo test; TodoWrite".into()
            })
        );
    }

    #[test]
    fn keeps_the_structured_outcome_out_of_the_activity() {
        let line = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "StructuredOutput", "input": {"outcome": "ready"}},
        ]}});

        let event = read_line(Role::SpecCheck, &line.to_string());

        assert_eq!(event.unwrap(), None);
    }

    #[test]
    fn shortens_a_long_activity() {
        let line = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "é".repeat(500)},
        ]}});

        let event = read_line(Role::Author, &line.to_string()).unwrap();

        let Some(EngineEvent::Activity { summary }) = event else {
            panic!("no activity: {event:?}");
        };
        assert_eq!(summary.chars().count(), SUMMARY_CHARS + 1);
    }

    #[test]
    fn reads_an_authors_outcome_with_its_session_and_cost() {
        let line = result(
            &json!({"structured_output": {"result": {"outcome": "done", "summary": "Adds the flag."}}}),
        );

        let event = read_line(Role::Author, &line);

        assert_eq!(
            event.unwrap(),
            Some(EngineEvent::Finished {
                outcome: Outcome::Author(AuthorOutcome::Done {
                    summary: "Adds the flag.".into()
                }),
                session: SessionId("s1".into()),
                usage: Usage {
                    tokens: Tokens(0),
                    cost: Some(Usd(0.25)),
                },
            })
        );
    }

    #[test]
    fn counts_only_what_this_run_spent_of_a_resumed_session() {
        let line = result(&json!({
            "total_cost_usd": 1.5,
            "usage": {"input_tokens": 90_000, "output_tokens": 9000},
            "model_usage_since_last_result": {
                "claude-opus-5-5": {"costUSD": 0.25, "inputTokens": 100, "outputTokens": 20, "cacheReadInputTokens": 3000, "cacheCreationInputTokens": 400},
                "claude-haiku-5-5": {"costUSD": 0.125, "inputTokens": 50, "outputTokens": 10},
            },
            "structured_output": {"result": {"outcome": "failed", "reason": "no network"}},
        }));

        let event = read_line(Role::Author, &line).unwrap();

        assert!(matches!(
            event,
            Some(EngineEvent::Finished { usage, .. })
                if usage == Usage { tokens: Tokens(3580), cost: Some(Usd(0.375)) }
        ));
    }

    #[test]
    fn counts_the_tokens_of_the_whole_session_when_it_has_no_usage_per_model() {
        let line = result(&json!({
            "usage": {"input_tokens": 100, "output_tokens": 20, "cache_read_input_tokens": 3000, "cache_creation_input_tokens": 400},
            "structured_output": {"result": {"outcome": "failed", "reason": "no network"}},
        }));

        let event = read_line(Role::Author, &line).unwrap();

        assert!(matches!(
            event,
            Some(EngineEvent::Finished { usage, .. }) if usage.tokens == Tokens(3520)
        ));
    }

    #[test]
    fn reads_a_spec_checks_questions() {
        let line = result(
            &json!({"structured_output": {"result": {"outcome": "needs_input", "questions": ["Which currency?"]}}}),
        );

        let event = read_line(Role::SpecCheck, &line).unwrap();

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
        let line = result(
            &json!({"structured_output": {"result": {"outcome": "done", "note": {"sections": [
                {"section": "features", "lines": [{"text": "Carts", "pull_requests": [8, 9]}]},
            ]}}}}),
        );

        let event = read_line(Role::Releaser, &line).unwrap();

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
        let line = result(
            &json!({"structured_output": {"result": {"outcome": "request_changes", "comments": [
                {"path": "src/lib.rs", "line": 12, "body": "Handle the error."},
                {"body": "Add a test."},
            ]}}}),
        );

        let event = read_line(Role::Reviewer, &line).unwrap();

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
    fn refuses_an_outcome_missing_the_field_it_needs() {
        let line = result(&json!({"structured_output": {"result": {"outcome": "done"}}}));

        let event = read_line(Role::Author, &line);

        assert!(matches!(event, Err(PortError::Other(_))));
    }

    #[test]
    fn refuses_an_outcome_of_another_role() {
        let line = result(&json!({"structured_output": {"result": {"outcome": "approve"}}}));

        let event = read_line(Role::Author, &line);

        assert!(matches!(event, Err(PortError::Other(_))));
    }

    #[test]
    fn refuses_a_success_without_an_outcome() {
        let line = result(&json!({"result": "All done."}));

        let event = read_line(Role::Author, &line);

        assert!(matches!(event, Err(PortError::Other(_))));
    }

    #[test]
    fn reports_a_spent_budget() {
        let line = result(&json!({
            "subtype": "error_max_budget_usd",
            "is_error": true,
            "errors": ["Reached maximum budget ($0.5)"],
        }));

        let event = read_line(Role::Author, &line);

        assert_eq!(
            event.unwrap(),
            Some(EngineEvent::Stopped {
                reason: StopReason::BudgetSpent,
                session: Some(SessionId("s1".into())),
                usage: Usage {
                    tokens: Tokens(0),
                    cost: Some(Usd(0.25)),
                },
            })
        );
    }

    #[test]
    fn reports_an_error_with_its_messages() {
        let line = result(&json!({
            "subtype": "error_during_execution",
            "is_error": true,
            "errors": ["No conversation found with session ID: s0"],
        }));

        let event = read_line(Role::Author, &line).unwrap();

        assert!(matches!(
            event,
            Some(EngineEvent::Stopped { reason: StopReason::Error(reason), .. })
                if reason == "No conversation found with session ID: s0"
        ));
    }

    #[test]
    fn reports_an_error_told_only_in_the_result_text() {
        let line =
            result(&json!({"is_error": true, "result": "Not logged in · Please run /login"}));

        let event = read_line(Role::Author, &line).unwrap();

        assert!(matches!(
            event,
            Some(EngineEvent::Stopped { reason: StopReason::Error(reason), .. })
                if reason == "Not logged in · Please run /login"
        ));
    }

    #[test]
    fn ignores_a_line_that_is_not_json() {
        let event = read_line(Role::Author, "Warning: something");

        assert_eq!(event.unwrap(), None);
    }
}
