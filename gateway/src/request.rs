//! What a run's request may ask of its provider: its own model, the fields and betas pi sends,
//! and the tools that run on the run's side, all of which the provider bills as the tokens the
//! gateway counts. The body is read without building its whole tree, so that its size alone
//! bounds what checking it takes.

use std::collections::BTreeMap;
use std::fmt;

use axum::body::Bytes;
use axum::http::HeaderMap;
use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, SeqAccess, Visitor};
use serde_json::value::RawValue;

use crate::usage::Dialect;

/// The output a call reserves, and is held to, when it sets no limit of its own.
const DEFAULT_MAX_OUTPUT: u64 = 32_768;

const ANTHROPIC_FIELDS: &[&str] = &[
    "model",
    "messages",
    "max_tokens",
    "stream",
    "system",
    "tools",
    "tool_choice",
    "thinking",
    "output_config",
    "metadata",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "cache_control",
    "betas",
    "thread",
];
const OPENAI_FIELDS: &[&str] = &[
    "model",
    "messages",
    "stream",
    "stream_options",
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
    "stop",
    "seed",
    "frequency_penalty",
    "presence_penalty",
    "response_format",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "tool_stream",
    "store",
    "user",
    "prompt_cache_key",
    "prompt_cache_retention",
    "reasoning_effort",
    "enable_thinking",
    "thinking",
    "chat_template_kwargs",
    "priority",
];
/// The Anthropic betas pi asks for, but the server-side fallback, which answers with another
/// model.
const ANTHROPIC_BETAS: &[&str] = &[
    "claude-code-20250219",
    "oauth-2025-04-20",
    "fine-grained-tool-streaming-2025-05-14",
    "interleaved-thinking-2025-05-14",
    "mid-conversation-output-config-2026-07-01",
    "thinking-binding-controls-2026-08-01",
    "inline-tools-2026-09-15",
    "message-threads-2026-08-12",
];
const ANTHROPIC_TOOLS: &[&str] = &["custom"];
const OPENAI_TOOLS: &[&str] = &["function", "custom"];
/// The headers of a run's request the provider gets: what says how to read it, and the
/// client's own description, which a subscription is checked by.
const ANTHROPIC_HEADERS: &[&str] = &[
    "content-type",
    "accept",
    "user-agent",
    "anthropic-version",
    "anthropic-beta",
    "anthropic-dangerous-direct-browser-access",
    "x-app",
];
const OPENAI_HEADERS: &[&str] = &["content-type", "accept", "user-agent"];
const CLIENT_HEADER_PREFIX: &str = "x-stainless-";

/// Why a request is not forwarded.
#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    Invalid(&'static str),
    WrongModel(String),
    /// What the provider bills beside the tokens, answers with another model, or what pi never
    /// sends.
    Unsupported(String),
}

/// The most output a call may ask for: it reserves that much, which would otherwise hold back
/// every run sharing its budget's day.
const MOST_OUTPUT: u64 = 1 << 20;

/// A request checked to call the run's model, and nothing billed beside its tokens.
#[derive(Debug)]
pub struct Checked {
    /// The request as the gateway read it, so that the provider reads nothing else.
    pub body: Bytes,
    pub stream: bool,
    pub max_output: u64,
}

pub fn checked(dialect: Dialect, model: &str, body: &[u8]) -> Result<Checked, Rejection> {
    // Checked first, as anything else would be read in full.
    if body.trim_ascii_start().first() != Some(&b'{') {
        return Err(Rejection::Invalid("the body is not a JSON object"));
    }
    let mut fields: BTreeMap<String, Box<RawValue>> =
        serde_json::from_slice(body).map_err(|_| Rejection::Invalid("the body is not JSON"))?;
    // A provider that matches keys regardless of case would read a model the gateway did not.
    if fields.keys().any(|key| {
        ["model", "stream"]
            .iter()
            .any(|name| key != name && key.eq_ignore_ascii_case(name))
    }) {
        return Err(Rejection::Invalid(
            "the body names its model or stream twice",
        ));
    }
    let (allowed, tools) = match dialect {
        Dialect::Anthropic => (ANTHROPIC_FIELDS, ANTHROPIC_TOOLS),
        Dialect::Openai => (OPENAI_FIELDS, OPENAI_TOOLS),
    };
    if let Some(field) = fields.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(Rejection::Unsupported(format!("the field {field}")));
    }
    let requested: String = field(&fields, "model")?.unwrap_or_default();
    if requested != model {
        return Err(Rejection::WrongModel(requested));
    }
    let stream = field::<bool>(&fields, "stream")?.unwrap_or(false);
    if let Some(raw) = fields.get("tools") {
        let all = Tools(tools)
            .deserialize(&mut serde_json::Deserializer::from_str(raw.get()))
            .map_err(|_| Rejection::Invalid("the tools are not a list of tools"))?;
        if !all {
            return Err(Rejection::Unsupported(
                "a tool the provider runs".to_owned(),
            ));
        }
    }
    let max_output = match dialect {
        Dialect::Anthropic => {
            if let Some(raw) = fields.get("messages") {
                let all = Messages
                    .deserialize(&mut serde_json::Deserializer::from_str(raw.get()))
                    .map_err(|_| Rejection::Invalid("the messages are not a list of messages"))?;
                if !all {
                    return Err(Rejection::Unsupported(
                        "a tool the provider runs".to_owned(),
                    ));
                }
            }
            if let Some(betas) = field::<Vec<String>>(&fields, "betas")? {
                betas_allowed(betas.iter().map(String::as_str))?;
            }
            field::<u64>(&fields, "max_tokens")?
                .ok_or(Rejection::Invalid("max_tokens is not a number of tokens"))?
        }
        Dialect::Openai => {
            let completion = field::<u64>(&fields, "max_completion_tokens")?;
            let legacy = field::<u64>(&fields, "max_tokens")?;
            if let Some(max) = completion.into_iter().chain(legacy).max() {
                max
            } else {
                fields.insert(
                    "max_completion_tokens".to_owned(),
                    raw(&DEFAULT_MAX_OUTPUT.to_string()),
                );
                DEFAULT_MAX_OUTPUT
            }
        }
    };
    // A stream reports its usage only when asked to.
    if dialect == Dialect::Openai && stream {
        fields.insert(
            "stream_options".to_owned(),
            raw(r#"{"include_usage":true}"#),
        );
    }
    let body = serde_json::to_vec(&fields)
        .map_err(|_| Rejection::Invalid("the body cannot be forwarded"))?;
    if max_output > MOST_OUTPUT {
        return Err(Rejection::Invalid(
            "the token limit is past what any model writes",
        ));
    }
    Ok(Checked {
        body: Bytes::from(body),
        stream,
        max_output,
    })
}

/// The headers of a run's request the provider gets, once its betas are checked.
pub fn forwarded_headers(dialect: Dialect, headers: &HeaderMap) -> Result<HeaderMap, Rejection> {
    let allowed = match dialect {
        Dialect::Anthropic => ANTHROPIC_HEADERS,
        Dialect::Openai => OPENAI_HEADERS,
    };
    let mut forwarded = HeaderMap::new();
    for (name, value) in headers {
        if !allowed.contains(&name.as_str()) && !name.as_str().starts_with(CLIENT_HEADER_PREFIX) {
            continue;
        }
        if name == "anthropic-beta" {
            let betas = value
                .to_str()
                .map_err(|_| Rejection::Invalid("the betas are not text"))?;
            betas_allowed(
                betas
                    .split(',')
                    .map(str::trim)
                    .filter(|beta| !beta.is_empty()),
            )?;
        }
        forwarded.append(name.clone(), value.clone());
    }
    Ok(forwarded)
}

fn betas_allowed<'a>(mut betas: impl Iterator<Item = &'a str>) -> Result<(), Rejection> {
    match betas.find(|beta| !ANTHROPIC_BETAS.contains(beta)) {
        Some(beta) => Err(Rejection::Unsupported(format!("the beta {beta}"))),
        None => Ok(()),
    }
}

fn field<T: de::DeserializeOwned>(
    fields: &BTreeMap<String, Box<RawValue>>,
    name: &'static str,
) -> Result<Option<T>, Rejection> {
    fields
        .get(name)
        .map(|raw| serde_json::from_str(raw.get()))
        .transpose()
        .map_err(|_| Rejection::Invalid(invalid(name)))
}

fn invalid(name: &'static str) -> &'static str {
    match name {
        "model" => "the model is not text",
        "stream" => "stream is not a boolean",
        "betas" => "the betas are not a list of text",
        _ => "a number of tokens is not a whole number",
    }
}

fn raw(json: &str) -> Box<RawValue> {
    RawValue::from_string(json.to_owned()).expect("a constant JSON value")
}

#[derive(Deserialize)]
struct Tool {
    #[serde(rename = "type")]
    kind: Option<String>,
}

impl Tool {
    fn allowed(&self, types: &[&str]) -> bool {
        self.kind
            .as_deref()
            .is_none_or(|kind| types.contains(&kind))
    }
}

/// Whether every tool of a list runs on the run's side, read one tool at a time.
struct Tools<'a>(&'a [&'a str]);

impl<'de> DeserializeSeed<'de> for Tools<'_> {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<bool, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Tools<'_> {
    type Value = bool;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a list of tools")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut tools: A) -> Result<bool, A::Error> {
        let mut all = true;
        while let Some(tool) = tools.next_element::<Tool>()? {
            all &= tool.allowed(self.0);
        }
        Ok(all)
    }
}

/// Whether every tool Anthropic's system messages add on the way runs on the run's side.
struct Messages;

impl<'de> DeserializeSeed<'de> for Messages {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<bool, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Messages {
    type Value = bool;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a list of messages")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut messages: A) -> Result<bool, A::Error> {
        let mut all = true;
        while let Some(message) = messages.next_element::<Message>()? {
            all &= message.content.is_none_or(|content| content.0);
        }
        Ok(all)
    }
}

#[derive(Deserialize)]
struct Message {
    content: Option<Content>,
}

/// A message's content, as whether the tools it adds run on the run's side.
struct Content(bool);

impl<'de> Deserialize<'de> for Content {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ContentVisitor).map(Content)
    }
}

struct ContentVisitor;

impl<'de> Visitor<'de> for ContentVisitor {
    type Value = bool;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("text or a list of blocks")
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut blocks: A) -> Result<bool, A::Error> {
        let mut all = true;
        while let Some(block) = blocks.next_element::<Block>()? {
            if block.kind.as_deref() == Some("tool_addition") {
                all &= block
                    .tool
                    .and_then(|tool| tool.definition)
                    .is_some_and(|definition| definition.allowed(ANTHROPIC_TOOLS));
            }
        }
        Ok(all)
    }
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type")]
    kind: Option<String>,
    tool: Option<AddedTool>,
}

#[derive(Deserialize)]
struct AddedTool {
    definition: Option<Tool>,
}

#[cfg(test)]
mod tests;
