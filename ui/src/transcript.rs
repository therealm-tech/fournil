//! A run's session as pi writes it in the run's engine state:
//! `sessions/<workspace>/<time>_<session>.jsonl`, one JSON entry per line. Everything in it was
//! written or read by an agent: it is mapped to text, never followed or interpreted.

use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::api::runs::{TranscriptEntryKind, TranscriptEntryResponse};
use crate::api::shared::Time;

const SESSIONS: &str = "sessions";
const SUMMARY_CHARS: usize = 200;
/// The arguments that best say what a tool was called on, most telling first.
const TOOL_SUBJECTS: &[&str] = &["command", "path", "pattern", "url", "query"];

/// The transcript of `session` in the engine state `engine_dir`, if pi wrote one.
///
/// # Errors
///
/// The engine state exists but cannot be listed.
pub fn locate(engine_dir: &Path, session: &str) -> io::Result<Option<PathBuf>> {
    let valid = !session.is_empty()
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid {
        tracing::warn!(session, "not a session id, no transcript read");
        return Ok(None);
    }
    let suffix = format!("_{session}.jsonl");
    let workspaces = match std::fs::read_dir(engine_dir.join(SESSIONS)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    for workspace in workspaces {
        let workspace = workspace?.path();
        if !workspace.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(&workspace)? {
            let path = file?.path();
            let named = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(&suffix));
            if named && path.is_file() {
                return Ok(Some(path));
            }
        }
    }
    Ok(None)
}

/// A transcript read as it grows: the whole lines appended since the last read.
#[derive(Debug)]
pub struct TranscriptFile {
    path: PathBuf,
    offset: u64,
    reader: EntryReader,
}

impl TranscriptFile {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            reader: EntryReader::default(),
        }
    }

    /// # Errors
    ///
    /// The file cannot be opened or read.
    pub fn read_new(&mut self) -> io::Result<Vec<TranscriptEntryResponse>> {
        let mut file = std::fs::File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::new(file);
        let mut entries = Vec::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line)?;
            if read == 0 || line.last() != Some(&b'\n') {
                break;
            }
            self.offset += read as u64;
            match serde_json::from_slice::<Value>(&line) {
                Ok(value) => entries.extend(self.reader.entries(&value)),
                Err(error) => {
                    tracing::debug!(path = %self.path.display(), %error, "skipping a transcript line that does not read");
                }
            }
        }
        Ok(entries)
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

fn assistant_block(block: &Value) -> Option<Step> {
    match block.get("type")?.as_str()? {
        "text" => {
            let text = block.get("text")?.as_str()?;
            (!text.trim().is_empty()).then(|| Step::text(TranscriptEntryKind::Agent, text))
        }
        "toolCall" => {
            let name = block.get("name")?.as_str()?.to_owned();
            let arguments = block.get("arguments").cloned().unwrap_or(Value::Null);
            let subject = TOOL_SUBJECTS
                .iter()
                .find_map(|key| arguments.get(key).and_then(Value::as_str))
                .map_or_else(|| summary(&arguments.to_string()), summary);
            Some(Step {
                kind: TranscriptEntryKind::ToolCall,
                tool: Some(name),
                text: subject,
                detail: serde_json::to_string_pretty(&arguments).ok(),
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
