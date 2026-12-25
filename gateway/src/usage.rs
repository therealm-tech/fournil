//! What a call used, read from the provider's answer as it streams through: server-sent events
//! or one JSON body, in the Anthropic Messages or the `OpenAI` chat completions dialect.

use domain::budget::{Tokens, Usage};
use domain::run::{Prices, Usd};
use serde::Deserialize;
use serde_json::Value;

/// The longest line of an answer that is read for its usage; a longer one is passed on unread.
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// What a token is worth in bytes of JSON when the answer gives no count: few enough that the
/// estimate errs on the side of more tokens.
const BYTES_PER_TOKEN: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Anthropic,
    Openai,
}

/// The tokens of one call, by what they cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counted {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// Written to the cache, for five minutes or for an hour.
    pub cache_write: u64,
    /// Of `cache_write`, what was written for an hour, which costs twice a fresh input.
    pub cache_write_long: u64,
}

impl Counted {
    fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    /// Everything the request read, its cache included: what picks a price tier.
    fn read(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    fn max(self, other: Self) -> Self {
        Self {
            input: self.input.max(other.input),
            output: self.output.max(other.output),
            cache_read: self.cache_read.max(other.cache_read),
            cache_write: self.cache_write.max(other.cache_write),
            cache_write_long: self.cache_write_long.max(other.cache_write_long),
        }
    }

    fn minus(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_sub(other.input),
            output: self.output.saturating_sub(other.output),
            cache_read: self.cache_read.saturating_sub(other.cache_read),
            cache_write: self.cache_write.saturating_sub(other.cache_write),
            cache_write_long: self.cache_write_long.saturating_sub(other.cache_write_long),
        }
    }
}

/// What `delta` of a call that read `read` tokens costs, `None` without prices.
// Token counts stay far below 2^52, where an f64 holds every integer.
#[allow(clippy::cast_precision_loss)]
fn cost(prices: Option<&Prices>, read: u64, delta: Counted) -> Option<Usd> {
    let rates = prices?.rates(read);
    let long = delta.cache_write_long.min(delta.cache_write);
    let dollars = rates.input * delta.input as f64
        + rates.output * delta.output as f64
        + rates.cache_read * delta.cache_read as f64
        + rates.cache_write * (delta.cache_write - long) as f64
        + rates.input * 2.0 * long as f64;
    Some(Usd(dollars / 1_000_000.0))
}

#[derive(Deserialize, Default)]
struct AnthropicUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_creation: Option<CacheCreation>,
}

#[derive(Deserialize, Default)]
struct CacheCreation {
    ephemeral_1h_input_tokens: Option<u64>,
}

impl AnthropicUsage {
    fn counted(&self) -> Counted {
        Counted {
            input: self.input_tokens.unwrap_or_default(),
            output: self.output_tokens.unwrap_or_default(),
            cache_read: self.cache_read_input_tokens.unwrap_or_default(),
            cache_write: self.cache_creation_input_tokens.unwrap_or_default(),
            cache_write_long: self
                .cache_creation
                .as_ref()
                .and_then(|c| c.ephemeral_1h_input_tokens)
                .unwrap_or_default(),
        }
    }
}

#[derive(Deserialize)]
struct OpenaiUsage {
    #[serde(default)]
    prompt_tokens: u64,
    completion_tokens: Option<u64>,
    prompt_tokens_details: Option<PromptDetails>,
}

#[derive(Deserialize)]
struct PromptDetails {
    #[serde(default)]
    cached_tokens: u64,
}

impl OpenaiUsage {
    fn counted(&self) -> Counted {
        let cached = self
            .prompt_tokens_details
            .as_ref()
            .map_or(0, |d| d.cached_tokens)
            .min(self.prompt_tokens);
        Counted {
            input: self.prompt_tokens - cached,
            output: self.completion_tokens.unwrap_or_default(),
            cache_read: cached,
            ..Counted::default()
        }
    }
}

/// What a call may use at most before it is forwarded: its request read as input, and as much
/// output as it allows itself.
// A request stays far below 2^64 bytes.
#[allow(clippy::cast_possible_truncation)]
pub fn reservation(prices: Option<&Prices>, request_bytes: usize, max_output: u64) -> Usage {
    let counted = Counted {
        input: (request_bytes as u64).div_ceil(BYTES_PER_TOKEN),
        output: max_output,
        ..Counted::default()
    };
    Usage {
        tokens: Tokens(counted.total()),
        cost: cost(prices, counted.input, counted),
    }
}

/// Follows one call's answer: what it counted so far, and what of it was already charged.
pub struct Meter {
    dialect: Dialect,
    /// Whether the answer is a stream of events, or one JSON body read once it ends.
    stream: bool,
    request_bytes: u64,
    answer_bytes: u64,
    line: Vec<u8>,
    /// Past `MAX_LINE_BYTES`, the rest of the line is skipped.
    skipping: bool,
    body: Vec<u8>,
    seen: Counted,
    /// Whether the answer gave its final count, the one that holds the output.
    settled: bool,
    charged: Counted,
}

impl Meter {
    #[must_use]
    pub fn new(dialect: Dialect, stream: bool, request_bytes: usize) -> Self {
        Self {
            dialect,
            stream,
            request_bytes: request_bytes as u64,
            answer_bytes: 0,
            line: Vec::new(),
            skipping: false,
            body: Vec::new(),
            seen: Counted::default(),
            settled: false,
            charged: Counted::default(),
        }
    }

    /// Reads one more piece of the answer.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.answer_bytes += bytes.len() as u64;
        if !self.stream {
            if self.body.len() + bytes.len() <= MAX_LINE_BYTES {
                self.body.extend_from_slice(bytes);
            }
            return;
        }
        let mut rest = bytes;
        while let Some(end) = rest.iter().position(|b| *b == b'\n') {
            if !self.skipping {
                self.line.extend_from_slice(&rest[..end]);
                let line = std::mem::take(&mut self.line);
                self.event_line(&line);
            }
            self.line.clear();
            self.skipping = false;
            rest = &rest[end + 1..];
        }
        if !self.skipping {
            if self.line.len() + rest.len() > MAX_LINE_BYTES {
                self.line.clear();
                self.skipping = true;
            } else {
                self.line.extend_from_slice(rest);
            }
        }
    }

    /// The answer ended: a JSON body is read now, and an answer that never gave its final
    /// count is estimated from its size and the request's.
    pub fn finish(&mut self) {
        if self.stream {
            let line = std::mem::take(&mut self.line);
            if !self.skipping {
                self.event_line(&line);
            }
        } else if let Ok(body) = serde_json::from_slice::<Value>(&self.body)
            && let Some(usage) = body.get("usage")
        {
            self.settled = self.usage(usage);
        }
        if !self.settled {
            let estimate = Counted {
                input: self.request_bytes.div_ceil(BYTES_PER_TOKEN),
                output: self.answer_bytes.div_ceil(BYTES_PER_TOKEN),
                ..Counted::default()
            };
            tracing::warn!(
                dialect = ?self.dialect,
                input = estimate.input,
                output = estimate.output,
                "the answer gave no usage, estimating it from its size"
            );
            self.seen = Counted {
                input: self.seen.input.max(estimate.input),
                output: self.seen.output.max(estimate.output),
                ..self.seen
            };
        }
    }

    /// What the answer counted since the last charge, as a usage priced with `prices`.
    pub fn charge(&mut self, prices: Option<&Prices>) -> Option<Usage> {
        let delta = self.seen.minus(self.charged);
        if delta.total() == 0 {
            return None;
        }
        self.charged = self.seen;
        Some(Usage {
            tokens: Tokens(delta.total()),
            cost: cost(prices, self.seen.read(), delta),
        })
    }

    fn event_line(&mut self, line: &[u8]) {
        let Some(data) = line.strip_prefix(b"data:") else {
            return;
        };
        // Most events are deltas of text: only those that mention a usage are parsed.
        if !data.windows(5).any(|w| w == b"usage") {
            return;
        }
        let Ok(event) = serde_json::from_slice::<Value>(data.trim_ascii()) else {
            return;
        };
        match self.dialect {
            Dialect::Anthropic => match event.get("type").and_then(Value::as_str) {
                Some("message_start") => {
                    if let Some(usage) = event.get("message").and_then(|m| m.get("usage")) {
                        self.usage(usage);
                    }
                }
                Some("message_delta") => {
                    if let Some(usage) = event.get("usage") {
                        self.settled |= self.usage(usage);
                    }
                }
                _ => {}
            },
            Dialect::Openai => {
                if let Some(usage) = event.get("usage") {
                    self.settled |= self.usage(usage);
                }
            }
        }
    }

    /// Counts are cumulative: the largest of each seen so far is the call's. Returns whether
    /// the usage holds an output count, which only a final count does: a usage that is not
    /// one, `null` included, leaves the call to be estimated.
    fn usage(&mut self, usage: &Value) -> bool {
        let counted = match self.dialect {
            Dialect::Anthropic => serde_json::from_value::<AnthropicUsage>(usage.clone())
                .ok()
                .map(|u| (u.counted(), u.output_tokens.is_some())),
            Dialect::Openai => serde_json::from_value::<OpenaiUsage>(usage.clone())
                .ok()
                .map(|u| (u.counted(), u.completion_tokens.is_some())),
        };
        let Some((counted, output)) = counted else {
            return false;
        };
        self.seen = self.seen.max(counted);
        output
    }
}

#[cfg(test)]
mod tests;
