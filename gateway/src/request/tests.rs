use axum::http::{HeaderMap, HeaderValue};
use serde_json::{Value, json};

use super::*;

fn anthropic() -> Value {
    json!({"model": "claude-test", "max_tokens": 10, "stream": true, "messages": []})
}

fn openai() -> Value {
    json!({"model": "gpt-test", "stream": true, "messages": []})
}

fn check(dialect: Dialect, body: &Value) -> Result<Checked, Rejection> {
    let model = match dialect {
        Dialect::Anthropic => "claude-test",
        Dialect::Openai => "gpt-test",
    };
    checked(dialect, model, &serde_json::to_vec(body).unwrap())
}

fn forwarded(checked: &Checked) -> Value {
    serde_json::from_slice(&checked.body).unwrap()
}

#[test]
fn takes_what_pi_sends_to_anthropic() {
    let mut body = anthropic();
    body["system"] =
        json!([{"type": "text", "text": "be brief", "cache_control": {"type": "ephemeral"}}]);
    body["thinking"] = json!({"type": "adaptive"});
    body["betas"] = json!(["interleaved-thinking-2025-05-14"]);
    body["thread"] = json!({"type": "create"});

    let checked = check(Dialect::Anthropic, &body).unwrap();

    assert_eq!((checked.stream, checked.max_output), (true, 10));
    assert_eq!(forwarded(&checked), body);
}

#[test]
fn refuses_a_field_pi_never_sends() {
    let mut body = anthropic();
    body["context_management"] = json!({"edits": [{"type": "compact_20260112"}]});

    let checked = check(Dialect::Anthropic, &body);

    assert_eq!(
        checked.unwrap_err(),
        Rejection::Unsupported("the field context_management".to_owned())
    );
}

#[test]
fn refuses_a_beta_pi_never_asks_for_in_the_body() {
    let mut body = anthropic();
    body["betas"] = json!(["context-1m-2025-08-07"]);

    let checked = check(Dialect::Anthropic, &body);

    assert_eq!(
        checked.unwrap_err(),
        Rejection::Unsupported("the beta context-1m-2025-08-07".to_owned())
    );
}

#[test]
fn refuses_a_beta_pi_never_asks_for_in_a_header() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "anthropic-beta",
        HeaderValue::from_static("oauth-2025-04-20, server-side-fallback-2026-07-01"),
    );

    let forwarded = forwarded_headers(Dialect::Anthropic, &headers);

    assert_eq!(
        forwarded.unwrap_err(),
        Rejection::Unsupported("the beta server-side-fallback-2026-07-01".to_owned())
    );
}

#[test]
fn forwards_only_the_headers_that_say_how_to_read_the_request() {
    let mut headers = HeaderMap::new();
    headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    headers.insert("x-stainless-lang", HeaderValue::from_static("js"));
    headers.insert("x-api-key", HeaderValue::from_static("fournil-token"));
    headers.insert("x-forwarded-for", HeaderValue::from_static("10.0.0.1"));

    let forwarded = forwarded_headers(Dialect::Anthropic, &headers).unwrap();

    let mut names: Vec<_> = forwarded
        .keys()
        .map(axum::http::HeaderName::as_str)
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["anthropic-version", "x-stainless-lang"]);
}

#[test]
fn refuses_a_cap_that_is_not_a_whole_number() {
    let mut body = anthropic();
    body["max_tokens"] = json!(128_000.0);

    let checked = check(Dialect::Anthropic, &body);

    assert!(matches!(checked, Err(Rejection::Invalid(_))));
}

#[test]
fn refuses_an_anthropic_request_without_a_cap() {
    let mut body = anthropic();
    body.as_object_mut().unwrap().remove("max_tokens");

    let checked = check(Dialect::Anthropic, &body);

    assert!(matches!(checked, Err(Rejection::Invalid(_))));
}

#[test]
fn caps_an_openai_request_that_sets_no_cap_of_its_own() {
    let checked = check(Dialect::Openai, &openai()).unwrap();

    assert_eq!(checked.max_output, DEFAULT_MAX_OUTPUT);
    assert_eq!(
        forwarded(&checked)["max_completion_tokens"],
        json!(DEFAULT_MAX_OUTPUT)
    );
}

#[test]
fn reserves_the_larger_of_two_openai_caps() {
    let mut body = openai();
    body["max_tokens"] = json!(100);
    body["max_completion_tokens"] = json!(4000);

    let checked = check(Dialect::Openai, &body).unwrap();

    assert_eq!(checked.max_output, 4000);
}

#[test]
fn refuses_several_openai_choices() {
    let mut body = openai();
    body["n"] = json!(128);

    let checked = check(Dialect::Openai, &body);

    assert_eq!(
        checked.unwrap_err(),
        Rejection::Unsupported("the field n".to_owned())
    );
}

#[test]
fn asks_an_openai_stream_for_its_usage() {
    let mut body = openai();
    body["stream_options"] = json!({"include_usage": false});

    let checked = check(Dialect::Openai, &body).unwrap();

    assert_eq!(
        forwarded(&checked)["stream_options"],
        json!({"include_usage": true})
    );
}

#[test]
fn refuses_a_body_that_is_not_an_object_before_reading_it() {
    let checked = checked(Dialect::Anthropic, "claude-test", b"[0,0,0,0]");

    assert_eq!(
        checked.unwrap_err(),
        Rejection::Invalid("the body is not a JSON object")
    );
}

#[test]
fn refuses_messages_that_are_not_messages() {
    let mut body = anthropic();
    body["messages"] = json!([0, 0, 0]);

    let checked = check(Dialect::Anthropic, &body);

    assert!(matches!(checked, Err(Rejection::Invalid(_))));
}

#[test]
fn takes_messages_whose_content_is_text_or_blocks() {
    let mut body = anthropic();
    body["messages"] = json!([
        {"role": "user", "content": "hi"},
        {"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": "read", "input": {"tools": [{"type": "x"}]}}]},
        {"role": "system", "content": [{"type": "tool_addition", "tool": {"type": "tool_definition", "definition": {"name": "edit", "input_schema": {}}}}]},
    ]);

    let checked = check(Dialect::Anthropic, &body);

    assert!(checked.is_ok(), "{checked:?}");
}
