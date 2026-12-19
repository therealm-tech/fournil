//! The lines `pi --mode json` prints, one JSON object each, keyed by `type`: fournil reads the
//! `session` header, the end of each text and the start of each tool call, each `message_end`
//! and `compaction_end`, and the final `agent_settled`.

use domain::budget::{Tokens, Usage};
use domain::outcome::{AuthorOutcome, Outcome, ReleaserOutcome, Role, SpecCheckOutcome, Verdict};
use domain::ports::engine::{EngineEvent, StopReason, StreamReader};
use domain::ports::{PortError, PortResult};
use domain::run::{SessionId, Usd};
use serde::Deserialize;
use serde_json::Value;
use tracing::debug;

const SUMMARY_CHARS: usize = 200;
/// The arguments that best say what a tool was called on, most telling first.
const TOOL_SUBJECTS: &[&str] = &["command", "path", "pattern", "url"];

#[derive(Debug, thiserror::Error)]
pub enum StreamError {
    #[error("the run ended before pi named its session")]
    NoSession,
    #[error("the last message holds no JSON outcome")]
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

/// What one message or compaction used.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Used {
    #[serde(default)]
    input: u64,
    #[serde(default)]
    output: u64,
    #[serde(default)]
    cache_read: u64,
    #[serde(default)]
    cache_write: u64,
    #[serde(default)]
    cost: Cost,
}

#[derive(Deserialize, Default)]
struct Cost {
    #[serde(default)]
    total: f64,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Block {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Message {
    role: String,
    /// A string in a user message, blocks in the agent's.
    #[serde(default)]
    content: Value,
    usage: Option<Used>,
    #[serde(rename = "stopReason")]
    stop_reason: Option<String>,
    #[serde(rename = "errorMessage")]
    error: Option<String>,
}

/// The agent's last message: the one that holds the outcome once the run settles.
struct Last {
    text: String,
    stop_reason: String,
    error: Option<String>,
}

pub struct PiReader {
    role: Role,
    /// Whether the run's model has a price: pi counts a model without one at no cost.
    priced: bool,
    session: Option<SessionId>,
    cost: Usd,
    tokens: Tokens,
    last: Option<Last>,
}

impl PiReader {
    #[must_use]
    pub fn new(role: Role, priced: bool) -> Self {
        Self {
            role,
            priced,
            session: None,
            cost: Usd::default(),
            tokens: Tokens::default(),
            last: None,
        }
    }

    fn usage(&self) -> Usage {
        Usage {
            tokens: self.tokens,
            cost: self.priced.then_some(self.cost),
        }
    }

    /// The usage so far, `used` counted in.
    fn count(&mut self, used: &Used) -> EngineEvent {
        self.cost = self.cost + Usd(used.cost.total);
        self.tokens =
            self.tokens + Tokens(used.input + used.output + used.cache_read + used.cache_write);
        EngineEvent::Used {
            usage: self.usage(),
        }
    }

    fn message_end(&mut self, value: &Value) -> Option<EngineEvent> {
        let message: Message = serde_json::from_value(value.get("message")?.clone()).ok()?;
        if message.role == "assistant" {
            self.remember(&message);
        }
        message.usage.map(|used| self.count(&used))
    }

    fn remember(&mut self, message: &Message) {
        let blocks: Vec<Block> =
            serde_json::from_value(message.content.clone()).unwrap_or_default();
        self.last = Some(Last {
            text: blocks
                .into_iter()
                .filter_map(|b| match b {
                    Block::Text { text } => Some(text),
                    Block::Other => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
            stop_reason: message.stop_reason.clone().unwrap_or_default(),
            error: message.error.clone(),
        });
    }

    fn compaction_end(&mut self, value: &Value) -> Option<EngineEvent> {
        let used = value
            .get("result")
            .and_then(|r| r.get("usage"))
            .and_then(|u| serde_json::from_value::<Used>(u.clone()).ok())?;
        Some(self.count(&used))
    }

    /// The end of the run: pi exits with 0 even when it was aborted, so the stop reason of its
    /// last message says whether it finished.
    fn settled(&mut self, aborted: bool) -> PortResult<EngineEvent> {
        let usage = self.usage();
        debug!(tokens = usage.tokens.0, cost = ?usage.cost, "the run settled");
        let stopped = |reason: String| EngineEvent::Stopped {
            reason: StopReason::Error(reason),
            session: self.session.clone(),
            usage,
        };
        if aborted {
            return Ok(stopped("the run was aborted".into()));
        }
        let Some(last) = self.last.take() else {
            return Ok(stopped("the agent ended without a message".into()));
        };
        let reason = match last.stop_reason.as_str() {
            "stop" => {
                let output = outcome_json(&last.text).ok_or(StreamError::NoOutcome)?;
                return Ok(EngineEvent::Finished {
                    outcome: outcome(self.role, output)?,
                    session: self.session.clone().ok_or(StreamError::NoSession)?,
                    usage,
                });
            }
            "length" => "the model reached its output limit".to_owned(),
            "error" => last.error.unwrap_or_else(|| "the model call failed".into()),
            other => format!("the agent stopped on `{other}`"),
        };
        Ok(stopped(reason))
    }
}

impl StreamReader for PiReader {
    fn read_line(&mut self, line: &str) -> PortResult<Option<EngineEvent>> {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            debug!(line, "not a JSON line");
            return Ok(None);
        };
        match value.get("type").and_then(Value::as_str) {
            Some("session") => {
                let Some(id) = value.get("id").and_then(Value::as_str) else {
                    return Ok(None);
                };
                let session = SessionId(id.to_owned());
                self.session = Some(session.clone());
                Ok(Some(EngineEvent::SessionStarted { session }))
            }
            Some("message_update") => Ok(said(&value)),
            Some("tool_execution_start") => Ok(Some(EngineEvent::Activity {
                summary: tool_summary(
                    value
                        .get("toolName")
                        .and_then(Value::as_str)
                        .unwrap_or("tool"),
                    value.get("args").unwrap_or(&Value::Null),
                ),
            })),
            Some("message_end") => Ok(self.message_end(&value)),
            Some("compaction_end") => Ok(self.compaction_end(&value)),
            Some("agent_settled") => {
                let aborted = value.get("aborted").and_then(Value::as_bool) == Some(true);
                self.settled(aborted).map(Some)
            }
            _ => Ok(None),
        }
    }
}

/// The first line of a text the agent finished writing.
fn said(value: &Value) -> Option<EngineEvent> {
    let event = value.get("assistantMessageEvent")?;
    if event.get("type").and_then(Value::as_str) != Some("text_end") {
        return None;
    }
    let line = event
        .get("content")
        .and_then(Value::as_str)?
        .lines()
        .find(|l| !l.trim().is_empty())?;
    Some(EngineEvent::Activity {
        summary: truncate(line.trim()),
    })
}

fn tool_summary(name: &str, arguments: &Value) -> String {
    let detail = TOOL_SUBJECTS
        .iter()
        .find_map(|key| arguments.get(key).and_then(Value::as_str))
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

/// The last ```` ```json ```` fence of the message, or the message itself when it is nothing
/// but a JSON object.
fn outcome_json(text: &str) -> Option<Value> {
    let mut fences = Vec::new();
    let mut open: Option<(usize, Vec<&str>)> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let ticks = trimmed.len() - trimmed.trim_start_matches('`').len();
        match &mut open {
            Some((width, body)) => {
                if ticks >= *width && trimmed.len() == ticks {
                    fences.push(body.join("\n"));
                    open = None;
                } else {
                    body.push(line);
                }
            }
            None if ticks >= 3 && trimmed[ticks..].trim() == "json" => {
                open = Some((ticks, Vec::new()));
            }
            None => {}
        }
    }
    fences
        .iter()
        .rev()
        .map(String::as_str)
        .chain(std::iter::once(text))
        .find_map(|candidate| {
            serde_json::from_str::<Value>(candidate.trim())
                .ok()
                .filter(Value::is_object)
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
mod tests;
