//! A run's session as pi writes it in its engine's state, which the artifact store keeps:
//! `sessions/<workspace>/<time>_<session>.jsonl`, one JSON entry per line. Everything in it was
//! written or read by an agent: it is mapped to text, never followed or interpreted.

use std::path::PathBuf;

use domain::ports::PortResult;
use domain::ports::artifacts::ArtifactStore;
use domain::run::RunId;
use serde_json::Value;

use crate::api::runs::{TranscriptEntryKind, TranscriptEntryResponse};
use crate::api::shared::Time;

const SESSIONS: &str = "sessions";
const SUMMARY_CHARS: usize = 200;
/// The arguments that best say what a tool was called on, most telling first.
const TOOL_SUBJECTS: &[&str] = &["command", "path", "pattern", "url", "query"];

/// The transcript of `session` among `files`, those the store keeps of the engine's state, if pi
/// wrote one.
pub fn locate(files: Vec<PathBuf>, session: &str) -> Option<PathBuf> {
    let valid = !session.is_empty()
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid {
        tracing::warn!(session, "not a session id, no transcript read");
        return None;
    }
    let suffix = format!("_{session}.jsonl");
    files.into_iter().find(|file| {
        let mut parts = file.iter();
        let sessions = parts.next().is_some_and(|first| first == SESSIONS);
        let name = parts.nth(1).and_then(|name| name.to_str());
        sessions && parts.next().is_none() && name.is_some_and(|name| name.ends_with(&suffix))
    })
}

/// The longest line parsed: an agent can write any, and a parsed one takes many times its size.
const MAX_LINE: usize = 2 * 1024 * 1024;

/// The most bytes a tool's input gains when it is indented.
const MAX_INDENT: usize = 64 * 1024;

/// A transcript read as it grows: the whole lines the store gained since the last read.
#[derive(Debug)]
pub struct Transcript<A> {
    artifacts: A,
    run: RunId,
    file: PathBuf,
    offset: u64,
    /// The start of a line whose end the store does not have yet.
    partial: Vec<u8>,
    /// Whether that line is past `MAX_LINE`, and skipped to its end.
    oversized: bool,
    reader: EntryReader,
}

impl<A: ArtifactStore> Transcript<A> {
    #[must_use]
    pub fn new(artifacts: A, run: RunId, file: PathBuf) -> Self {
        Self {
            artifacts,
            run,
            file,
            offset: 0,
            partial: Vec::new(),
            oversized: false,
            reader: EntryReader::default(),
        }
    }

    /// The entries of the next few parts the store has, none once it has no more. An agent can
    /// write millions of them: a caller lets go of those it does not need before it reads on.
    ///
    /// # Errors
    ///
    /// The store cannot be read: the next read goes on from there.
    pub async fn read_next(&mut self) -> PortResult<Option<Vec<TranscriptEntryResponse>>> {
        let bytes = self
            .artifacts
            .read_state(&self.run, &self.file, self.offset)
            .await?;
        if bytes.is_empty() {
            return Ok(None);
        }
        self.offset += bytes.len() as u64;
        Ok(Some(self.take_lines(&bytes)))
    }

    fn take_lines(&mut self, bytes: &[u8]) -> Vec<TranscriptEntryResponse> {
        let mut entries = Vec::new();
        let mut lines = bytes.split(|byte| *byte == b'\n');
        let rest = lines.next_back().unwrap_or_default();
        for end in lines {
            self.extend_line(end);
            let line = std::mem::take(&mut self.partial);
            if std::mem::take(&mut self.oversized) {
                tracing::warn!(run = %self.run, "skipping a transcript line that is too long");
                continue;
            }
            if line.is_empty() {
                continue;
            }
            match serde_json::from_slice::<Value>(&line) {
                Ok(value) => entries.extend(self.reader.entries(&value)),
                Err(error) => {
                    tracing::debug!(run = %self.run, %error, "skipping a transcript line that does not read");
                }
            }
        }
        self.extend_line(rest);
        entries
    }

    fn extend_line(&mut self, bytes: &[u8]) {
        if self.oversized || self.partial.len() + bytes.len() > MAX_LINE {
            self.oversized = true;
            self.partial = Vec::new();
        } else {
            self.partial.extend_from_slice(bytes);
        }
    }
}

/// Turns transcript lines into entries, numbered from 0.
#[derive(Debug, Default)]
struct EntryReader {
    next: u64,
}

impl EntryReader {
    fn entries(&mut self, line: &Value) -> Vec<TranscriptEntryResponse> {
        if line.get("type").and_then(Value::as_str) != Some("message") {
            return Vec::new();
        }
        let at = line
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|t| t.parse().ok())
            .map(Time);
        let Some(message) = line.get("message") else {
            return Vec::new();
        };
        let content = message.get("content");
        let steps = match (message.get("role").and_then(Value::as_str), content) {
            (Some("user"), Some(Value::String(text))) => {
                vec![Step::text(TranscriptEntryKind::Input, text)]
            }
            (Some("user"), Some(Value::Array(blocks))) => blocks
                .iter()
                .filter_map(|b| text_block(b).map(|t| Step::text(TranscriptEntryKind::Input, t)))
                .collect(),
            (Some("assistant"), Some(Value::Array(blocks))) => {
                blocks.iter().filter_map(assistant_block).collect()
            }
            (Some("toolResult"), _) => vec![tool_result(message)],
            _ => Vec::new(),
        };
        steps
            .into_iter()
            .map(|step| {
                let index = self.next;
                self.next += 1;
                TranscriptEntryResponse {
                    index,
                    kind: step.kind,
                    tool: step.tool,
                    text: step.text,
                    detail: step.detail,
                    at,
                }
            })
            .collect()
    }
}

fn text_block(block: &Value) -> Option<&str> {
    (block.get("type")?.as_str()? == "text")
        .then(|| block.get("text")?.as_str())
        .flatten()
}

fn tool_result(message: &Value) -> Step {
    let output = message
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(text_block)
        .collect::<Vec<_>>()
        .join("\n");
    let text = summary(&output);
    let detail = (text != output).then_some(output);
    Step {
        kind: TranscriptEntryKind::ToolResult,
        tool: message
            .get("toolName")
            .and_then(Value::as_str)
            .map(str::to_owned),
        text,
        detail,
    }
}

/// `value` indented, unless that makes it many times longer: each level of nesting indents every
/// line under it, and an agent chooses the levels.
fn indented(value: &Value) -> String {
    let compact = value.to_string();
    let room = compact.len() + (compact.len() * 3).min(MAX_INDENT);
    let mut indented = vec![0; room];
    let mut left = indented.as_mut_slice();
    if serde_json::to_writer_pretty(&mut left, value).is_err() {
        return compact;
    }
    let written = room - left.len();
    indented.truncate(written);
    indented.shrink_to_fit();
    String::from_utf8(indented).unwrap_or(compact)
}

fn assistant_block(block: &Value) -> Option<Step> {
    match block.get("type")?.as_str()? {
        "text" => {
            let text = block.get("text")?.as_str()?;
            (!text.trim().is_empty()).then(|| Step::text(TranscriptEntryKind::Agent, text))
        }
        "toolCall" => {
            let name = block.get("name")?.as_str()?.to_owned();
            let arguments = block.get("arguments").unwrap_or(&Value::Null);
            let subject = TOOL_SUBJECTS
                .iter()
                .find_map(|key| arguments.get(key).and_then(Value::as_str))
                .map_or_else(|| summary(&arguments.to_string()), summary);
            Some(Step {
                kind: TranscriptEntryKind::ToolCall,
                tool: Some(name),
                text: subject,
                detail: Some(indented(arguments)),
            })
        }
        _ => None,
    }
}

struct Step {
    kind: TranscriptEntryKind,
    tool: Option<String>,
    text: String,
    detail: Option<String>,
}

impl Step {
    fn text(kind: TranscriptEntryKind, text: &str) -> Self {
        Self {
            kind,
            tool: None,
            text: text.to_owned(),
            detail: None,
        }
    }
}

/// The first line that says something, cut to a length that fits on one line.
fn summary(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    match line.char_indices().nth(SUMMARY_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests;
