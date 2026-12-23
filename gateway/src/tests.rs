use std::time::Duration;

use domain::budget::{Tokens, Usage};
use domain::ports::gateway::{GatewayAccess, ModelGateway};
use domain::run::{Model, ModelAccess, Prices, RunId, RunModel, Usd};
use domain::secret::Secret;
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

const KEY: &str = "sk-ant-the-workspace-key";
const ANSWER: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-test\",\"usage\":{\"input_tokens\":1000,\"output_tokens\":1}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":500}}\n\n";

struct Served {
    gateway: Gateway,
    provider: MockServer,
    client: reqwest::Client,
}

async fn served() -> Served {
    served_draining(Duration::from_secs(5)).await
}

async fn served_draining(drain: Duration) -> Served {
    let provider = MockServer::start().await;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let gateway = Gateway::new(format!("http://{address}{PATH}"))
        .unwrap()
        .with_anthropic(&provider.uri(), drain);
    tokio::spawn(axum::serve(listener, router(gateway.clone())).into_future());
    Served {
        gateway,
        provider,
        client: reqwest::Client::new(),
    }
}

fn model(access: ModelAccess) -> RunModel {
    RunModel {
        id: Model("claude-test".to_owned()),
        access,
        prices: Some(Prices::flat(3.0, 15.0)),
    }
}

fn api_key() -> RunModel {
    model(ModelAccess::AnthropicApiKey(Secret::new(KEY)))
}

fn messages(model: &str) -> Value {
    json!({"model": model, "max_tokens": 10, "stream": true, "messages": []})
}

async fn answers_anthropic(provider: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ANSWER, "text/event-stream"))
        .mount(provider)
        .await;
}

async fn answers_anthropic_after(provider: &MockServer, delay: Duration) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(ANSWER, "text/event-stream")
                .set_delay(delay),
        )
        .mount(provider)
        .await;
}

impl Served {
    fn open(&self, run: &str, model: &RunModel, budget: Option<Usd>) -> GatewayAccess {
        self.gateway
            .admit(&RunId(run.to_owned()), model, budget)
            .unwrap()
    }

    async fn call(&self, access: &GatewayAccess, body: &Value) -> reqwest::Response {
        self.client
            .post(format!("{}/v1/messages?beta=true", access.base_url))
            .header("x-api-key", access.token.expose())
            .header("anthropic-version", "2023-06-01")
            .json(body)
            .send()
            .await
            .unwrap()
    }

    /// Starts a call, and returns once the provider has it.
    async fn call_under_way(&self, access: &GatewayAccess, body: &Value) {
        let sent = self.provider.received_requests().await.unwrap().len();
        let client = self.client.clone();
        let url = format!("{}/v1/messages", access.base_url);
        let token = access.token.expose().to_owned();
        let body = body.clone();
        tokio::spawn(async move {
            let _ = client
                .post(url)
                .header("x-api-key", token)
                .json(&body)
                .send()
                .await;
        });
        while self.provider.received_requests().await.unwrap().len() == sent {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn close(&self, run: &str) -> Usage {
        self.gateway.close(&RunId(run.to_owned())).await.unwrap()
    }
}

#[tokio::test]
async fn forwards_a_call_with_the_workspace_key_in_place_of_the_run_token() {
    let served = served().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", KEY))
        .and(header("anthropic-version", "2023-06-01"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ANSWER, "text/event-stream"))
        .expect(1)
        .mount(&served.provider)
        .await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 200);
    assert_eq!(answer.text().await.unwrap(), ANSWER);
}

#[tokio::test]
async fn counts_what_the_provider_says_the_call_used() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    served
        .call(&access, &messages("claude-test"))
        .await
        .text()
        .await
        .unwrap();

    let usage = served.close("r1").await;

    assert_eq!(usage.tokens, Tokens(1500));
    let cost = usage.cost.unwrap().0;
    assert!((cost - (1000.0 * 3.0 + 500.0 * 15.0) / 1e6).abs() < 1e-9);
}

#[tokio::test]
async fn reports_the_usage_once_it_changes() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let start = Usage {
        tokens: Tokens(0),
        cost: Some(Usd(0.0)),
    };
    let run = RunId("r1".to_owned());
    let watching = served.gateway.used(&run, start);
    served.call(&access, &messages("claude-test")).await;

    let usage = tokio::time::timeout(Duration::from_secs(5), watching).await;

    assert!(usage.unwrap().tokens.0 > 0);
}

#[tokio::test]
async fn hands_a_subscription_run_a_token_pi_takes_for_one() {
    let served = served().await;

    let access = served.open(
        "r1",
        &model(ModelAccess::ClaudeSubscription(Secret::new(
            "sk-ant-oat01-real",
        ))),
        Some(Usd(1.0)),
    );

    assert!(access.token.expose().starts_with("sk-ant-oat01-"));
    assert_ne!(access.token.expose(), "sk-ant-oat01-real");
}

#[tokio::test]
async fn forwards_a_subscription_call_with_the_subscription_token_as_a_bearer() {
    let served = served().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("authorization", "Bearer sk-ant-oat01-real"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ANSWER, "text/event-stream"))
        .expect(1)
        .mount(&served.provider)
        .await;
    let access = served.open(
        "r1",
        &model(ModelAccess::ClaudeSubscription(Secret::new(
            "sk-ant-oat01-real",
        ))),
        Some(Usd(1.0)),
    );

    let answer = served
        .client
        .post(format!("{}/v1/messages", access.base_url))
        .bearer_auth(access.token.expose())
        .json(&messages("claude-test"))
        .send()
        .await
        .unwrap();

    assert_eq!(answer.status(), 200);
}

#[tokio::test]
async fn asks_an_openai_stream_for_its_usage_and_forwards_the_endpoint_key() {
    let served = served().await;
    let endpoint = format!("{}/v1", served.provider.uri());
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer endpoint-key"))
        .and(body_partial_json(
            json!({"stream_options": {"include_usage": true}}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\ndata: [DONE]\n\n",
            "text/event-stream",
        ))
        .expect(1)
        .mount(&served.provider)
        .await;
    let access = served.open(
        "r1",
        &model(ModelAccess::OpenaiCompatible {
            base_url: endpoint,
            key: Some(Secret::new("endpoint-key")),
        }),
        Some(Usd(1.0)),
    );
    served
        .client
        .post(format!("{}/chat/completions", access.base_url))
        .bearer_auth(access.token.expose())
        .json(&json!({"model": "claude-test", "stream": true, "messages": []}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let usage = served.close("r1").await;

    assert_eq!(usage.tokens, Tokens(15));
}

#[tokio::test]
async fn refuses_an_unknown_token() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let forged = GatewayAccess {
        base_url: served.open("r1", &api_key(), Some(Usd(1.0))).base_url,
        token: Secret::new("fournil-forged"),
    };

    let answer = served.call(&forged, &messages("claude-test")).await;

    assert_eq!(answer.status(), 401);
}

#[tokio::test]
async fn refuses_a_token_once_its_run_is_closed() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    served.close("r1").await;

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 401);
}

#[tokio::test]
async fn refuses_a_call_to_another_model() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));

    let answer = served.call(&access, &messages("claude-pricier")).await;

    assert_eq!(answer.status(), 400);
}

#[tokio::test]
async fn takes_the_model_without_its_thinking_level() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let thinking = RunModel {
        id: Model("claude-test:high".to_owned()),
        ..api_key()
    };
    let access = served.open("r1", &thinking, Some(Usd(1.0)));

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 200);
}

#[tokio::test]
async fn refuses_fallback_models() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let mut body = messages("claude-test");
    body["fallbacks"] = json!([{"model": "claude-pricier"}]);

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[tokio::test]
async fn refuses_a_call_once_the_run_spent_its_budget() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(0.01)));
    served
        .call(&access, &messages("claude-test"))
        .await
        .text()
        .await
        .unwrap();

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 403);
}

#[tokio::test]
async fn refuses_no_call_of_a_run_without_a_budget_and_counts_each() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), None);

    let mut statuses = Vec::new();
    for _ in 0..3 {
        let answer = served.call(&access, &messages("claude-test")).await;
        statuses.push(answer.status().as_u16());
        answer.text().await.unwrap();
    }

    let usage = served.close("r1").await;
    assert_eq!(statuses, [200; 3]);
    assert_eq!(usage.tokens, Tokens(4500));
    assert!((usage.cost.unwrap().0 - 0.0315).abs() < 1e-9);
}

#[tokio::test]
async fn counts_the_tokens_of_a_run_without_a_budget_or_a_price() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let unpriced = RunModel {
        prices: None,
        ..api_key()
    };
    let access = served.open("r1", &unpriced, None);
    let answer = served.call(&access, &messages("claude-test")).await;
    answer.text().await.unwrap();

    let usage = served.close("r1").await;

    assert_eq!((usage.tokens, usage.cost), (Tokens(1500), None));
}

#[tokio::test]
async fn holds_back_a_call_of_a_run_without_a_budget_past_the_calls_it_may_have_under_way() {
    let served = served().await;
    answers_anthropic_after(&served.provider, Duration::from_millis(500)).await;
    let access = served.open("r1", &api_key(), None);
    for _ in 0..MAX_CALLS {
        served
            .call_under_way(&access, &messages("claude-test"))
            .await;
    }

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 429);
}

#[tokio::test]
async fn keeps_an_anthropic_token_off_the_openai_path() {
    let served = served().await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let openai = access
        .base_url
        .replace(server::ANTHROPIC_PATH, server::OPENAI_PATH);

    let answer = served
        .client
        .post(format!("{openai}/chat/completions"))
        .bearer_auth(access.token.expose())
        .json(&json!({"model": "claude-test", "messages": []}))
        .send()
        .await
        .unwrap();

    assert_eq!(answer.status(), 401);
}

#[tokio::test]
async fn counts_a_call_whose_run_stopped_listening() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    drop(served.call(&access, &messages("claude-test")).await);

    let usage = served.close("r1").await;

    assert_eq!(usage.tokens, Tokens(1500));
}

#[tokio::test]
async fn charges_nothing_for_a_call_the_provider_refused() {
    let served = served().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(529).set_body_json(json!({"type": "error"})))
        .mount(&served.provider)
        .await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    served.call(&access, &messages("claude-test")).await;

    let usage = served.close("r1").await;

    assert_eq!(usage.tokens, Tokens(0));
}

#[tokio::test]
async fn refuses_to_open_a_run_twice() {
    let served = served().await;
    served.open("r1", &api_key(), Some(Usd(1.0)));

    let opened = served
        .gateway
        .open(&RunId("r1".to_owned()), &api_key(), Some(Usd(1.0)))
        .await;

    assert!(opened.is_err());
}

const CONTROL: &str = "a-control-token-of-at-least-32-bytes";

/// `served`'s control API, driven with `token`.
async fn driven_with(served: &Served, token: &str) -> RemoteGateway {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let control = control_router(served.gateway.clone(), &Secret::new(CONTROL));
    tokio::spawn(axum::serve(listener, control).into_future());
    RemoteGateway::new(&format!("http://{address}/"), Secret::new(token)).unwrap()
}

#[tokio::test]
async fn lets_a_run_in_through_its_control_api() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let remote = driven_with(&served, CONTROL).await;
    let access = remote
        .open(&RunId("r1".to_owned()), &api_key(), Some(Usd(1.0)))
        .await
        .unwrap();

    let response = served.call(&access, &messages("claude-test")).await;

    assert_eq!(response.status(), 200);
}

#[tokio::test]
async fn returns_what_a_run_used_when_its_control_api_closes_it() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let remote = driven_with(&served, CONTROL).await;
    let run = RunId("r1".to_owned());
    let access = remote.open(&run, &api_key(), Some(Usd(1.0))).await.unwrap();
    served
        .call(&access, &messages("claude-test"))
        .await
        .text()
        .await
        .unwrap();

    let usage = remote.close(&run).await.unwrap();

    assert_eq!(usage.tokens, Tokens(1500));
}

#[tokio::test]
async fn reads_what_a_run_used_through_its_control_api_once_it_changes() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let remote = driven_with(&served, CONTROL).await;
    let run = RunId("r1".to_owned());
    let access = remote.open(&run, &api_key(), Some(Usd(1.0))).await.unwrap();
    let known = Usage {
        tokens: Tokens(0),
        cost: Some(Usd(0.0)),
    };
    let used = tokio::spawn({
        let remote = remote.clone();
        let run = run.clone();
        async move { remote.used(&run, known).await }
    });
    served
        .call(&access, &messages("claude-test"))
        .await
        .text()
        .await
        .unwrap();

    let usage = tokio::time::timeout(Duration::from_secs(5), used).await;

    assert_eq!(usage.unwrap().unwrap().tokens, Tokens(1500));
}

#[tokio::test]
async fn reads_nothing_more_of_a_run_its_control_api_closed() {
    let served = served().await;
    let remote = driven_with(&served, CONTROL).await;
    let run = RunId("r1".to_owned());
    remote.open(&run, &api_key(), Some(Usd(1.0))).await.unwrap();
    remote.close(&run).await.unwrap();

    let used = tokio::time::timeout(
        Duration::from_millis(300),
        remote.used(&run, Usage::default()),
    )
    .await;

    assert!(used.is_err());
}

#[tokio::test]
async fn refuses_a_control_call_without_the_control_token() {
    let served = served().await;
    let remote = driven_with(&served, "another-token-of-at-least-32-bytes").await;

    let opened = remote
        .open(&RunId("r1".to_owned()), &api_key(), Some(Usd(1.0)))
        .await;

    assert!(matches!(opened, Err(PortError::Denied(_))), "{opened:?}");
}

#[tokio::test]
async fn refuses_to_let_a_run_in_twice_through_its_control_api() {
    let served = served().await;
    let remote = driven_with(&served, CONTROL).await;
    let run = RunId("r1".to_owned());
    remote.open(&run, &api_key(), Some(Usd(1.0))).await.unwrap();

    let opened = remote.open(&run, &api_key(), Some(Usd(1.0))).await;

    assert!(opened.is_err());
}

#[tokio::test]
async fn carries_a_subscription_and_its_prices_through_the_control_api() {
    let served = served().await;
    let remote = driven_with(&served, CONTROL).await;
    let mut subscription = model(ModelAccess::ClaudeSubscription(Secret::new(
        "sk-ant-oat01-x",
    )));
    subscription.prices = Some(Prices {
        tiers: vec![domain::run::Tier {
            above: 200_000,
            rates: Prices::flat(6.0, 22.5).rates,
        }],
        ..Prices::flat(3.0, 15.0)
    });

    let access = remote
        .open(&RunId("r1".to_owned()), &subscription, Some(Usd(1.0)))
        .await
        .unwrap();

    let lease = served.gateway.lease(access.token.expose()).unwrap();
    assert!(access.token.expose().starts_with(SUBSCRIPTION_PREFIX));
    assert_eq!(lease.prices, subscription.prices);
}

#[test]
fn reads_a_control_token_without_its_trailing_newline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("token");
    std::fs::write(&path, format!("{CONTROL}\n")).unwrap();

    let token = read_control_token(&path).unwrap();

    assert_eq!(token.expose(), CONTROL);
}

#[test]
fn refuses_a_short_control_token() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("token");
    std::fs::write(&path, "short\n").unwrap();

    let token = read_control_token(&path);

    assert!(matches!(token, Err(CommandError::ShortToken(_))));
}

#[tokio::test]
async fn counts_a_call_whose_run_hung_up_before_the_answer_began() {
    let served = served().await;
    answers_anthropic_after(&served.provider, Duration::from_millis(300)).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let hung_up = served
        .client
        .post(format!("{}/v1/messages", access.base_url))
        .header("x-api-key", access.token.expose())
        .json(&messages("claude-test"))
        .timeout(Duration::from_millis(50))
        .send()
        .await;
    assert!(hung_up.is_err());

    let usage = served.close("r1").await;

    assert_eq!(usage.tokens, Tokens(1500));
}

#[tokio::test]
async fn holds_back_a_call_its_budget_cannot_cover_beside_one_under_way() {
    let served = served().await;
    answers_anthropic_after(&served.provider, Duration::from_millis(500)).await;
    let access = served.open("r1", &api_key(), Some(Usd(0.005)));
    let mut body = messages("claude-test");
    body["max_tokens"] = json!(600);
    served.call_under_way(&access, &body).await;

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 429);
}

#[tokio::test]
async fn holds_back_a_call_past_the_calls_a_run_may_have_under_way() {
    let served = served().await;
    answers_anthropic_after(&served.provider, Duration::from_millis(500)).await;
    let access = served.open("r1", &api_key(), Some(Usd(100.0)));
    for _ in 0..MAX_CALLS {
        served
            .call_under_way(&access, &messages("claude-test"))
            .await;
    }

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 429);
}

#[tokio::test]
async fn charges_what_a_call_reserved_when_its_run_closes_before_it_ends() {
    let served = served_draining(Duration::from_millis(50)).await;
    answers_anthropic_after(&served.provider, Duration::from_secs(5)).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let body = messages("claude-test");
    served.call_under_way(&access, &body).await;

    let usage = served.close("r1").await;

    let request = serde_json::to_vec(&body).unwrap().len() as u64;
    assert_eq!(usage.tokens, Tokens(request.div_ceil(3) + 10));
}

#[tokio::test]
async fn knows_no_usage_of_a_run_it_never_opened() {
    let served = served().await;

    let closed = served.gateway.close(&RunId("r1".to_owned())).await;

    assert!(closed.is_err());
}

#[tokio::test]
async fn refuses_an_unknown_token_before_reading_the_body() {
    let served = served().await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));

    let answer = served
        .client
        .post(format!("{}/v1/messages", access.base_url))
        .header("x-api-key", "fournil-unknown")
        .body(reqwest::Body::wrap_stream(futures_util::stream::pending::<
            Result<Vec<u8>, std::io::Error>,
        >()))
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .unwrap();

    assert_eq!(answer.status(), 401);
}

#[tokio::test]
async fn refuses_a_tool_the_provider_runs() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let mut body = messages("claude-test");
    body["tools"] = json!([{"type": "web_search_20250305", "name": "web_search"}]);

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[tokio::test]
async fn refuses_a_tool_the_provider_runs_added_on_the_way() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let mut body = messages("claude-test");
    body["messages"] = json!([{"role": "system", "content": [{
        "type": "tool_addition",
        "tool": {"type": "tool_definition", "definition": {"type": "code_execution_20250825", "name": "code_execution"}},
    }]}]);

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[tokio::test]
async fn forwards_the_tools_a_run_runs_itself() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let mut body = messages("claude-test");
    body["tools"] = json!([
        {"name": "read", "input_schema": {"type": "object"}},
        {"type": "custom", "name": "edit", "input_schema": {"type": "object"}},
    ]);

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 200);
}

#[tokio::test]
async fn refuses_a_feature_billed_beside_the_tokens() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let mut body = messages("claude-test");
    body["speed"] = json!("fast");

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[tokio::test]
async fn refuses_a_stream_flag_that_is_not_a_boolean() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let mut body = messages("claude-test");
    body["stream"] = json!("true");

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[tokio::test]
async fn refuses_a_model_named_in_another_case() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let mut body = messages("claude-test");
    body["Model"] = json!("claude-pricier");

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[tokio::test]
async fn forwards_the_body_as_it_read_it() {
    let served = served().await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0)));
    let twice = r#"{"model":"claude-pricier","model":"claude-test","max_tokens":10,"stream":true,"messages":[]}"#;

    served
        .client
        .post(format!("{}/v1/messages", access.base_url))
        .header("x-api-key", access.token.expose())
        .header("content-type", "application/json")
        .body(twice)
        .send()
        .await
        .unwrap();

    let forwarded = served.provider.received_requests().await.unwrap();
    let forwarded = String::from_utf8_lossy(&forwarded[0].body).into_owned();
    assert!(!forwarded.contains("claude-pricier"), "{forwarded}");
}

/// A provider that reads a request and hangs up without answering.
async fn hanging_up() -> String {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut read = vec![0_u8; 64 * 1024];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut read).await;
        }
    });
    format!("http://{address}")
}

#[tokio::test]
async fn charges_what_a_call_reserved_when_the_provider_hangs_up_on_it() {
    let provider = hanging_up().await;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let gateway = Gateway::new(format!("http://{address}{PATH}"))
        .unwrap()
        .with_anthropic(&provider, Duration::from_secs(5));
    tokio::spawn(axum::serve(listener, router(gateway.clone())).into_future());
    let access = gateway
        .admit(&RunId("r1".to_owned()), &api_key(), Some(Usd(1.0)))
        .unwrap();
    let body = messages("claude-test");
    let answer = reqwest::Client::new()
        .post(format!("{}/v1/messages", access.base_url))
        .header("x-api-key", access.token.expose())
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 502);

    let usage = gateway.close(&RunId("r1".to_owned())).await.unwrap();

    let request = serde_json::to_vec(&body).unwrap().len() as u64;
    assert_eq!(usage.tokens, Tokens(request.div_ceil(3) + 10));
}
