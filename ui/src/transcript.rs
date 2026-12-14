//! A run's session transcript as Claude Code writes it in the run's engine state:
//! `projects/<workspace>/<session>.jsonl`, one JSON object per line. Everything in it was
//! written or read by an agent: it is mapped to text, never followed or interpreted.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::api::runs::{TranscriptEntryKind, TranscriptEntryResponse};
use crate::api::shared::Time;

const PROJECTS: &str = "projects";
const SUMMARY_CHARS: usize = 200;
/// The input keys that best say what a tool was called on, most telling first.
const TOOL_SUBJECTS: &[&str] = &[
    "command",
    "file_path",
    "path",
    "pattern",
    "url",
    "query",
    "description",
];

/// The transcript of `session` in the engine state `engine_dir`, if Claude Code wrote one.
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
    let file = format!("{session}.jsonl");
    let workspaces = match std::fs::read_dir(engine_dir.join(PROJECTS)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    for workspace in workspaces {
        let path = workspace?.path().join(&file);
        if path.is_file() {
            return Ok(Some(path));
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

/// Turns transcript lines into entries, numbered from 0, remembering which tool each call
/// went to so that its result names it.
#[derive(Debug, Default)]
struct EntryReader {
    tools: HashMap<String, String>,
    next: u64,
}

impl EntryReader {
    fn entries(&mut self, line: &Value) -> Vec<TranscriptEntryResponse> {
        if line.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || line.get("isMeta").and_then(Value::as_bool) == Some(true)
        {
            return Vec::new();
        }
        let at = line
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|t| t.parse().ok())
            .map(Time);
        let content = line.get("message").and_then(|m| m.get("content"));
        let steps = match (line.get("type").and_then(Value::as_str), content) {
            (Some("user"), Some(Value::String(text))) => {
                vec![Step::text(TranscriptEntryKind::Input, text)]
            }
            (Some("user"), Some(Value::Array(blocks))) => {
                blocks.iter().filter_map(|b| self.user_block(b)).collect()
            }
            (Some("assistant"), Some(Value::Array(blocks))) => blocks
                .iter()
                .filter_map(|b| self.assistant_block(b))
                .collect(),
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

    fn user_block(&self, block: &Value) -> Option<Step> {
        match block.get("type")?.as_str()? {
            "text" => Some(Step::text(
                TranscriptEntryKind::Input,
                block.get("text")?.as_str()?,
            )),
            "tool_result" => {
                let output = match block.get("content") {
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Array(parts)) => parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                };
                let tool = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .and_then(|id| self.tools.get(id))
                    .cloned();
                let text = summary(&output);
                let detail = (text != output).then_some(output);
                Some(Step {
                    kind: TranscriptEntryKind::ToolResult,
                    tool,
                    text,
                    detail,
                })
            }
            _ => None,
        }
    }

    fn assistant_block(&mut self, block: &Value) -> Option<Step> {
        match block.get("type")?.as_str()? {
            "text" => {
                let text = block.get("text")?.as_str()?;
                (!text.trim().is_empty()).then(|| Step::text(TranscriptEntryKind::Agent, text))
            }
            "tool_use" => {
                let name = block.get("name")?.as_str()?.to_owned();
                if let Some(id) = block.get("id").and_then(Value::as_str) {
                    self.tools.insert(id.to_owned(), name.clone());
                }
                let input = block.get("input").cloned().unwrap_or(Value::Null);
                let subject = TOOL_SUBJECTS
                    .iter()
                    .find_map(|key| input.get(key).and_then(Value::as_str))
                    .map_or_else(|| summary(&input.to_string()), summary);
                Some(Step {
                    kind: TranscriptEntryKind::ToolCall,
                    tool: Some(name),
                    text: subject,
                    detail: serde_json::to_string_pretty(&input).ok(),
                })
            }
            _ => None,
        }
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
