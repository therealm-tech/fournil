use domain::budget::{Tokens, Usage};
use domain::run::{Prices, Rates, Tier, Usd};

use super::*;

fn prices() -> Prices {
    Prices {
        rates: Rates {
            input: 3.0,
            output: 15.0,
            cache_read: 0.3,
            cache_write: 3.75,
        },
        tiers: Vec::new(),
    }
}

fn sse(events: &[&str]) -> String {
    events
        .iter()
        .flat_map(|data| ["event: x\ndata: ", data, "\n\n"])
        .collect()
}

const MESSAGE_START: &str = r#"{"type":"message_start","message":{"id":"m","model":"claude-test","usage":{"input_tokens":1000,"cache_read_input_tokens":2000,"cache_creation_input_tokens":0,"output_tokens":1}}}"#;
const MESSAGE_DELTA: &str =
    r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":500}}"#;

fn assert_cost(usage: Usage, dollars: f64) {
    let cost = usage.cost.expect("a cost").0;
    assert!((cost - dollars).abs() < 1e-9, "{cost} is not {dollars}");
}

fn metered(dialect: Dialect, stream: bool, request_bytes: usize, answer: &str) -> Meter {
    let mut meter = Meter::new(dialect, stream, request_bytes);
    meter.feed(answer.as_bytes());
    meter.finish();
    meter
}

#[test]
fn counts_an_anthropic_stream_from_its_start_and_its_last_delta() {
    let mut meter = metered(
        Dialect::Anthropic,
        true,
        100,
        &sse(&[MESSAGE_START, MESSAGE_DELTA]),
    );

    let used = meter.charge(Some(&prices())).unwrap();

    assert_eq!(used.tokens, Tokens(3500));
    assert_cost(used, (1000.0 * 3.0 + 2000.0 * 0.3 + 500.0 * 15.0) / 1e6);
}

#[test]
fn charges_the_input_as_soon_as_the_stream_starts() {
    let mut meter = Meter::new(Dialect::Anthropic, true, 100);
    meter.feed(sse(&[MESSAGE_START]).as_bytes());

    let used = meter.charge(Some(&prices())).unwrap();

    assert_eq!(used.tokens, Tokens(3001));
}

#[test]
fn charges_only_what_came_since_the_last_charge() {
    let mut meter = Meter::new(Dialect::Anthropic, true, 100);
    meter.feed(sse(&[MESSAGE_START]).as_bytes());
    meter.charge(Some(&prices()));
    meter.feed(sse(&[MESSAGE_DELTA]).as_bytes());

    let used = meter.charge(Some(&prices())).unwrap();

    assert_eq!(used.tokens, Tokens(499));
}

#[test]
fn reads_an_event_split_across_pieces() {
    let stream = sse(&[MESSAGE_START, MESSAGE_DELTA]);
    let (first, second) = stream.split_at(40);
    let mut meter = Meter::new(Dialect::Anthropic, true, 100);
    meter.feed(first.as_bytes());
    meter.feed(second.as_bytes());
    meter.finish();

    let used = meter.charge(None).unwrap();

    assert_eq!(used.tokens, Tokens(3500));
}

#[test]
fn prices_an_hour_long_cache_write_at_twice_the_input() {
    let start = r#"{"type":"message_start","message":{"usage":{"input_tokens":0,"cache_creation_input_tokens":1000,"cache_creation":{"ephemeral_5m_input_tokens":400,"ephemeral_1h_input_tokens":600},"output_tokens":0}}}"#;
    let delta = r#"{"type":"message_delta","usage":{"output_tokens":0,"cache_creation_input_tokens":1000}}"#;
    let mut meter = metered(Dialect::Anthropic, true, 100, &sse(&[start, delta]));

    let used = meter.charge(Some(&prices())).unwrap();

    assert_eq!(used.tokens, Tokens(1000));
    assert_cost(used, (400.0 * 3.75 + 600.0 * 6.0) / 1e6);
}

#[test]
fn prices_a_long_request_at_its_tier() {
    let tiered = Prices {
        tiers: vec![Tier {
            above: 2500,
            rates: Rates {
                input: 6.0,
                output: 22.5,
                cache_read: 0.6,
                cache_write: 7.5,
            },
        }],
        ..prices()
    };
    let mut meter = metered(
        Dialect::Anthropic,
        true,
        100,
        &sse(&[MESSAGE_START, MESSAGE_DELTA]),
    );

    let used = meter.charge(Some(&tiered)).unwrap();

    assert_cost(used, (1000.0 * 6.0 + 2000.0 * 0.6 + 500.0 * 22.5) / 1e6);
}

#[test]
fn counts_an_anthropic_answer_in_one_body() {
    let body = r#"{"type":"message","usage":{"input_tokens":10,"output_tokens":20}}"#;
    let mut meter = metered(Dialect::Anthropic, false, 100, body);

    let used = meter.charge(None).unwrap();

    assert_eq!(used.tokens, Tokens(30));
}

#[test]
fn counts_an_openai_stream_from_its_usage_chunk() {
    let stream = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"usage\":null}\n\n\
        data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":200,\"prompt_tokens_details\":{\"cached_tokens\":400}}}\n\n\
        data: [DONE]\n\n";
    let mut meter = metered(Dialect::Openai, true, 100, stream);

    let used = meter.charge(Some(&prices())).unwrap();

    assert_eq!(used.tokens, Tokens(1200));
    assert_cost(used, (600.0 * 3.0 + 400.0 * 0.3 + 200.0 * 15.0) / 1e6);
}

#[test]
fn estimates_an_answer_that_gives_no_usage_from_its_size() {
    let stream = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n";
    let mut meter = metered(Dialect::Openai, true, 300, stream);

    let used = meter.charge(None).unwrap();

    assert_eq!(used.tokens, Tokens(100 + (stream.len() as u64).div_ceil(3)));
}

#[test]
fn estimates_an_answer_whose_usage_is_null() {
    let body = r#"{"choices":[{"message":{"content":"hi"}}],"usage":null}"#;
    let mut meter = metered(Dialect::Openai, false, 300, body);

    let used = meter.charge(None).unwrap();

    assert_eq!(used.tokens, Tokens(100 + (body.len() as u64).div_ceil(3)));
}

#[test]
fn estimates_the_output_of_a_stream_whose_last_delta_counts_nothing() {
    let stream = sse(&[MESSAGE_START, r#"{"type":"message_delta","usage":null}"#]);
    let mut meter = metered(Dialect::Anthropic, true, 30, &stream);

    let used = meter.charge(None).unwrap();

    assert_eq!(
        used.tokens,
        Tokens(1000 + 2000 + (stream.len() as u64).div_ceil(3))
    );
}

#[test]
fn reserves_the_request_as_input_and_its_whole_output() {
    let reserved = reservation(Some(&prices()), 3000, 500);

    assert_eq!(reserved.tokens, Tokens(1500));
    assert_cost(reserved, (1000.0 * 3.0 + 500.0 * 15.0) / 1e6);
}

#[test]
fn estimates_the_output_of_a_stream_cut_before_its_last_delta() {
    let stream = sse(&[MESSAGE_START]);
    let mut meter = metered(Dialect::Anthropic, true, 30, &stream);

    let used = meter.charge(None).unwrap();

    assert_eq!(
        used.tokens,
        Tokens(1000 + 2000 + (stream.len() as u64).div_ceil(3))
    );
}

#[test]
fn has_no_cost_without_prices() {
    let mut meter = metered(
        Dialect::Anthropic,
        true,
        100,
        &sse(&[MESSAGE_START, MESSAGE_DELTA]),
    );

    let used = meter.charge(None).unwrap();

    assert_eq!(used.cost, None::<Usd>);
}

#[test]
fn charges_nothing_twice() {
    let mut meter = metered(
        Dialect::Anthropic,
        true,
        100,
        &sse(&[MESSAGE_START, MESSAGE_DELTA]),
    );
    meter.charge(None);

    let used = meter.charge(None);

    assert_eq!(used, None);
}
