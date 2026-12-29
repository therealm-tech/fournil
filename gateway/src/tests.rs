use std::sync::LazyLock;
use std::time::Duration;

use domain::budget::{Tokens, Usage};
use domain::config::Component;
use domain::ports::gateway::{
    GatewayAccess, Metered, ModelGateway, ModelLeases, Opening, SharedDay,
};
use domain::run::{Model, ModelAccess, Prices, RunId, RunModel, Usd};
use domain::secret::Secret;
use serde_json::{Value, json};
use sqlx::PgPool;
use store_postgres::runs::PATIENCE;
use store_postgres::testing::{as_component, follow};
use tokio::task::JoinHandle;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

const KEY: &str = "sk-ant-the-workspace-key";
const ANSWER: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-test\",\"usage\":{\"input_tokens\":1000,\"output_tokens\":1}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":500}}\n\n";

/// A replica of the gateway and the leases it serves, both on the database as their roles.
struct Served {
    leases: RunLeases,
    meter: RunMeter,
    provider: MockServer,
    client: reqwest::Client,
    pool: PgPool,
}

async fn served(pool: &PgPool) -> Served {
    served_draining(pool, Duration::from_secs(5)).await
}

async fn served_draining(pool: &PgPool, drain: Duration) -> Served {
    let provider = MockServer::start().await;
    let url = replica(pool, &provider.uri(), Upkeep::default()).await;
    Served {
        leases: leases(pool, &url).await,
        meter: meter(pool, drain).await,
        provider,
        client: reqwest::Client::new(),
        pool: pool.clone(),
    }
}

/// The gateway's key pair, the same in every replica.
fn key() -> OpeningKey {
    static KEY: LazyLock<OpeningKey> = LazyLock::new(OpeningKey::generate);
    KEY.clone()
}

/// Starts a replica of the gateway reaching Anthropic's API at `anthropic`, and returns its URL.
async fn replica(pool: &PgPool, anthropic: &str, upkeep: Upkeep) -> String {
    let store = Leases::new(as_component(pool, Component::Gateway).await);
    let gateway = Gateway::new(&store, key())
        .unwrap()
        .with_anthropic(anthropic, upkeep);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(serve_runs(listener, gateway, std::future::pending()));
    url
}

/// The leases as the scheduler opens them, for the gateway at `url`.
async fn leases(pool: &PgPool, url: &str) -> RunLeases {
    let store = Leases::new(as_component(pool, Component::Scheduler).await);
    RunLeases::new(&store, key().sealing_key().clone(), url)
}

/// The runs' usage as a runner of its own follows it, and closes their leases.
async fn meter(pool: &PgPool, drain: Duration) -> RunMeter {
    let store = Leases::new(as_component(pool, Component::Runner).await);
    RunMeter::draining(&store, drain)
}

fn opening(run: &str, model: &RunModel, budget: Option<Usd>) -> Opening {
    Opening {
        run: RunId(run.to_owned()),
        model: model.clone(),
        budget,
        day: None,
    }
}

/// `access` through the replica at `url` rather than the one it names.
fn through(url: &str, access: &GatewayAccess) -> GatewayAccess {
    let path = &access.base_url[access.base_url.find(PATH).unwrap()..];
    GatewayAccess {
        base_url: format!("{url}{path}"),
        token: access.token.clone(),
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
    async fn open(&self, run: &str, model: &RunModel, budget: Option<Usd>) -> GatewayAccess {
        self.open_followed(&opening(run, model, budget)).await
    }

    /// Opens the lease of a run that a runner follows.
    async fn open_followed(&self, opening: &Opening) -> GatewayAccess {
        follow(&self.pool, &opening.run.0, Duration::ZERO).await;
        self.leases.open(opening).await.unwrap()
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

    /// Starts a call, and returns once the provider has it. Aborting it hangs up.
    async fn call_under_way(&self, access: &GatewayAccess, body: &Value) -> JoinHandle<()> {
        let sent = self.provider.received_requests().await.unwrap().len();
        let client = self.client.clone();
        let url = format!("{}/v1/messages", access.base_url);
        let token = access.token.expose().to_owned();
        let body = body.clone();
        let call = tokio::spawn(async move {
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
        call
    }

    async fn close(&self, run: &str) -> Usage {
        let closed = self.meter.close(&RunId(run.to_owned())).await;
        closed.unwrap().usage
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn forwards_a_call_with_the_workspace_key_in_place_of_the_run_token(pool: PgPool) {
    let served = served(&pool).await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", KEY))
        .and(header("anthropic-version", "2023-06-01"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ANSWER, "text/event-stream"))
        .expect(1)
        .mount(&served.provider)
        .await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 200);
    assert_eq!(answer.text().await.unwrap(), ANSWER);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn counts_what_the_provider_says_the_call_used(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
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

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn reports_the_usage_once_it_changes(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let start = Metered {
        usage: Usage {
            tokens: Tokens(0),
            cost: Some(Usd(0.0)),
        },
        spent: false,
    };
    let run = RunId("r1".to_owned());
    let watching = served.meter.used(&run, start);
    served.call(&access, &messages("claude-test")).await;

    let usage = tokio::time::timeout(Duration::from_secs(5), watching).await;

    assert!(usage.unwrap().usage.tokens.0 > 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hands_a_subscription_run_a_token_pi_takes_for_one(pool: PgPool) {
    let served = served(&pool).await;

    let access = served
        .open(
            "r1",
            &model(ModelAccess::ClaudeSubscription(Secret::new(
                "sk-ant-oat01-real",
            ))),
            Some(Usd(1.0)),
        )
        .await;

    assert!(access.token.expose().starts_with("sk-ant-oat01-"));
    assert_ne!(access.token.expose(), "sk-ant-oat01-real");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn forwards_a_subscription_call_with_the_subscription_token_as_a_bearer(pool: PgPool) {
    let served = served(&pool).await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("authorization", "Bearer sk-ant-oat01-real"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ANSWER, "text/event-stream"))
        .expect(1)
        .mount(&served.provider)
        .await;
    let access = served
        .open(
            "r1",
            &model(ModelAccess::ClaudeSubscription(Secret::new(
                "sk-ant-oat01-real",
            ))),
            Some(Usd(1.0)),
        )
        .await;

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

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn asks_an_openai_stream_for_its_usage_and_forwards_the_endpoint_key(pool: PgPool) {
    let served = served(&pool).await;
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
    let access = served
        .open(
            "r1",
            &model(ModelAccess::OpenaiCompatible {
                base_url: endpoint,
                key: Some(Secret::new("endpoint-key")),
            }),
            Some(Usd(1.0)),
        )
        .await;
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

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_an_unknown_token(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let forged = GatewayAccess {
        base_url: served.open("r1", &api_key(), Some(Usd(1.0))).await.base_url,
        token: Secret::new("fournil-forged"),
    };

    let answer = served.call(&forged, &messages("claude-test")).await;

    assert_eq!(answer.status(), 401);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_token_once_its_run_is_closed(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    served.close("r1").await;

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 401);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_call_to_another_model(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;

    let answer = served.call(&access, &messages("claude-pricier")).await;

    assert_eq!(answer.status(), 400);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn takes_the_model_without_its_thinking_level(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let thinking = RunModel {
        id: Model("claude-test:high".to_owned()),
        ..api_key()
    };
    let access = served.open("r1", &thinking, Some(Usd(1.0))).await;

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 200);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_fallback_models(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let mut body = messages("claude-test");
    body["fallbacks"] = json!([{"model": "claude-pricier"}]);

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_call_once_the_run_spent_its_budget(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(0.01))).await;
    served
        .call(&access, &messages("claude-test"))
        .await
        .text()
        .await
        .unwrap();

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 403);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_no_call_of_a_run_without_a_budget_and_counts_each(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), None).await;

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

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn counts_the_tokens_of_a_run_without_a_budget_or_a_price(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let unpriced = RunModel {
        prices: None,
        ..api_key()
    };
    let access = served.open("r1", &unpriced, None).await;
    let answer = served.call(&access, &messages("claude-test")).await;
    answer.text().await.unwrap();

    let usage = served.close("r1").await;

    assert_eq!((usage.tokens, usage.cost), (Tokens(1500), None));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn holds_back_a_call_of_a_run_without_a_budget_past_the_calls_it_may_have_under_way(
    pool: PgPool,
) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_mins(1)).await;
    let access = served.open("r1", &api_key(), None).await;
    for _ in 0..MAX_CALLS {
        served
            .call_under_way(&access, &messages("claude-test"))
            .await;
    }

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 429);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_an_anthropic_token_off_the_openai_path(pool: PgPool) {
    let served = served(&pool).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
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

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn counts_a_call_whose_run_stopped_listening(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    drop(served.call(&access, &messages("claude-test")).await);

    let usage = served.close("r1").await;

    assert_eq!(usage.tokens, Tokens(1500));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn charges_nothing_for_a_call_the_provider_refused(pool: PgPool) {
    let served = served(&pool).await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(529).set_body_json(json!({"type": "error"})))
        .mount(&served.provider)
        .await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    served.call(&access, &messages("claude-test")).await;

    let usage = served.close("r1").await;

    assert_eq!(usage.tokens, Tokens(0));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_to_open_a_run_twice(pool: PgPool) {
    let served = served(&pool).await;
    served.open("r1", &api_key(), Some(Usd(1.0))).await;

    let opened = served
        .leases
        .open(&opening("r1", &api_key(), Some(Usd(1.0))))
        .await;

    assert!(opened.is_err());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn counts_a_call_whose_run_hung_up_before_the_answer_began(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_secs(1)).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let call = served
        .call_under_way(&access, &messages("claude-test"))
        .await;
    call.abort();

    let usage = served.close("r1").await;

    assert_eq!(usage.tokens, Tokens(1500));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn holds_back_a_call_its_budget_cannot_cover_beside_one_under_way(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_mins(1)).await;
    let access = served.open("r1", &api_key(), Some(Usd(0.005))).await;
    let mut body = messages("claude-test");
    body["max_tokens"] = json!(600);
    served.call_under_way(&access, &body).await;

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 429);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn holds_back_a_call_past_the_calls_a_run_may_have_under_way(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_mins(1)).await;
    let access = served.open("r1", &api_key(), Some(Usd(100.0))).await;
    for _ in 0..MAX_CALLS {
        served
            .call_under_way(&access, &messages("claude-test"))
            .await;
    }

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.status(), 429);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn charges_what_a_call_reserved_when_its_run_closes_before_it_ends(pool: PgPool) {
    let served = served_draining(&pool, Duration::from_millis(50)).await;
    answers_anthropic_after(&served.provider, Duration::from_mins(1)).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let body = messages("claude-test");
    served.call_under_way(&access, &body).await;

    let usage = served.close("r1").await;

    let request = serde_json::to_vec(&body).unwrap().len() as u64;
    assert_eq!(usage.tokens, Tokens(request.div_ceil(3) + 10));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn knows_no_usage_of_a_run_it_never_opened(pool: PgPool) {
    let served = served(&pool).await;

    let closed = served.meter.close(&RunId("r1".to_owned())).await;

    assert!(closed.is_err());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_an_unknown_token_before_reading_the_body(pool: PgPool) {
    let served = served(&pool).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;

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

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_tool_the_provider_runs(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let mut body = messages("claude-test");
    body["tools"] = json!([{"type": "web_search_20250305", "name": "web_search"}]);

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_tool_the_provider_runs_added_on_the_way(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let mut body = messages("claude-test");
    body["messages"] = json!([{"role": "system", "content": [{
        "type": "tool_addition",
        "tool": {"type": "tool_definition", "definition": {"type": "code_execution_20250825", "name": "code_execution"}},
    }]}]);

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn forwards_the_tools_a_run_runs_itself(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let mut body = messages("claude-test");
    body["tools"] = json!([
        {"name": "read", "input_schema": {"type": "object"}},
        {"type": "custom", "name": "edit", "input_schema": {"type": "object"}},
    ]);

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 200);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_feature_billed_beside_the_tokens(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let mut body = messages("claude-test");
    body["speed"] = json!("fast");

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_stream_flag_that_is_not_a_boolean(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let mut body = messages("claude-test");
    body["stream"] = json!("true");

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_model_named_in_another_case(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let mut body = messages("claude-test");
    body["Model"] = json!("claude-pricier");

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn forwards_the_body_as_it_read_it(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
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

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn charges_what_a_call_reserved_when_the_provider_hangs_up_on_it(pool: PgPool) {
    let provider = hanging_up().await;
    let url = replica(&pool, &provider, Upkeep::default()).await;
    let leases = leases(&pool, &url).await;
    follow(&pool, "r1", Duration::ZERO).await;
    let access = leases
        .open(&opening("r1", &api_key(), Some(Usd(1.0))))
        .await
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

    let closing = meter(&pool, Duration::from_secs(5)).await;
    let usage = closing.close(&RunId("r1".to_owned())).await.unwrap().usage;

    let request = serde_json::to_vec(&body).unwrap().len() as u64;
    assert_eq!(usage.tokens, Tokens(request.div_ceil(3) + 10));
}

/// A call that may cost far more than its request.
fn long_messages() -> Value {
    let mut body = messages("claude-test");
    body["max_tokens"] = json!(600);
    body
}

/// The most a call of [`long_messages`] may cost.
fn long_messages_cost() -> f64 {
    let request = serde_json::to_vec(&long_messages()).unwrap().len();
    let reserved = usage::reservation(api_key().prices.as_ref(), request, 600);
    reserved.cost.unwrap().0
}

impl Served {
    /// A second replica of the gateway beside the first, for the same provider.
    async fn second(&self, upkeep: Upkeep) -> String {
        replica(&self.pool, &self.provider.uri(), upkeep).await
    }

    /// The statuses of as many calls at once as `accesses`, in order.
    async fn at_once(&self, accesses: &[GatewayAccess]) -> Vec<u16> {
        let body = long_messages();
        let calls = accesses.iter().map(|access| self.call(access, &body));
        let mut statuses: Vec<_> = futures_util::future::join_all(calls)
            .await
            .iter()
            .map(|answer| answer.status().as_u16())
            .collect();
        statuses.sort_unstable();
        statuses
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn two_replicas_let_in_together_only_the_calls_a_run_s_budget_covers(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_secs(5)).await;
    let second = served.second(Upkeep::default()).await;
    let budget = Usd(long_messages_cost() * 2.9);
    let first = served.open("r1", &api_key(), Some(budget)).await;
    let second = through(&second, &first);
    let accesses = [&first, &second, &first, &second, &first, &second].map(Clone::clone);

    let statuses = served.at_once(&accesses).await;

    assert_eq!(statuses, [200, 200, 200, 429, 429, 429]);
    assert_eq!(served.close("r1").await.tokens, Tokens(3 * 1500));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn two_replicas_count_together_the_calls_a_run_has_under_way(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_secs(5)).await;
    let second = served.second(Upkeep::default()).await;
    let first = served.open("r1", &api_key(), None).await;
    let second = through(&second, &first);
    let accesses: Vec<_> = [&first, &second]
        .into_iter()
        .cycle()
        .take(10)
        .cloned()
        .collect();

    let statuses = served.at_once(&accesses).await;

    assert_eq!(statuses, [200, 200, 200, 200, 200, 200, 200, 200, 429, 429]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn runs_sharing_a_day_let_in_together_only_the_calls_it_covers(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_secs(5)).await;
    let day = SharedDay {
        budget: Uuid::from_u128(1),
        day: jiff::civil::date(2026, 12, 13),
        limit: Usd(long_messages_cost() * 2.9),
        spent: Usd(0.0),
    };
    let mut accesses = Vec::new();
    for run in ["r1", "r2"] {
        let opening = Opening {
            day: Some(day),
            ..opening(run, &api_key(), None)
        };
        let access = served.open_followed(&opening).await;
        accesses.extend([access.clone(), access.clone(), access]);
    }

    let statuses = served.at_once(&accesses).await;

    assert_eq!(statuses, [200, 200, 200, 429, 429, 429]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn bills_the_calls_of_a_replica_that_died_what_they_reserved(pool: PgPool) {
    let served = served_draining(&pool, Duration::from_secs(10)).await;
    answers_anthropic_after(&served.provider, Duration::from_mins(1)).await;
    let upkeep = Upkeep {
        every: Duration::from_millis(100),
        ttl: Duration::from_secs(1),
        ..Upkeep::default()
    };
    served.second(upkeep).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let dying = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (to, provider) = (pool.clone(), served.provider.uri());
    let url = dying
        .spawn(async move { replica(&to, &provider, upkeep).await })
        .await
        .unwrap();
    let body = messages("claude-test");
    served.call_under_way(&through(&url, &access), &body).await;
    dying.shutdown_background();

    let usage = served.close("r1").await;

    let request = serde_json::to_vec(&body).unwrap().len() as u64;
    assert_eq!(usage.tokens, Tokens(request.div_ceil(3) + 10));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn a_replica_keeps_its_calls_past_the_time_one_lasts_without_renewal(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_secs(5)).await;
    let upkeep = Upkeep {
        every: Duration::from_millis(100),
        ttl: Duration::from_secs(2),
        ..Upkeep::default()
    };
    let second = served.second(upkeep).await;
    let access = served.open("r1", &api_key(), Some(Usd(1.0))).await;
    let access = through(&second, &access);

    let answer = served.call(&access, &messages("claude-test")).await;

    assert_eq!(answer.text().await.unwrap(), ANSWER);
    assert_eq!(served.close("r1").await.tokens, Tokens(1500));
}

/// Waits until the lease of `run` is marked closed.
async fn closed(pool: &PgPool, run: &str) {
    let query = "SELECT closed_at IS NOT NULL FROM gateway_leases WHERE run_id = $1";
    while !sqlx::query_scalar::<_, bool>(query)
        .bind(run)
        .fetch_one(pool)
        .await
        .unwrap()
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn every_replica_refuses_the_token_of_a_run_being_closed(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_secs(5)).await;
    let second = served.second(Upkeep::default()).await;
    let first = served.open("r1", &api_key(), None).await;
    let second = through(&second, &first);
    served
        .call_under_way(&first, &messages("claude-test"))
        .await;
    let meter = served.meter.clone();
    let closing = tokio::spawn(async move { meter.close(&RunId("r1".to_owned())).await });
    closed(&pool, "r1").await;

    let statuses = served.at_once(&[first, second]).await;

    assert_eq!(statuses, [401, 401]);
    assert_eq!(closing.await.unwrap().unwrap().usage.tokens, Tokens(1500));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn every_replica_refuses_the_token_of_a_run_nobody_follows(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let second = served.second(Upkeep::default()).await;
    let first = served.open("r1", &api_key(), None).await;
    let second = through(&second, &first);
    let accesses = [first, second];
    served.at_once(&accesses).await;
    follow(&pool, "r1", PATIENCE + Duration::from_secs(1)).await;

    let statuses = served.at_once(&accesses).await;

    assert_eq!(statuses, [401, 401]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn a_replica_that_starts_serves_a_run_still_followed(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), None).await;
    follow(&pool, "r1", PATIENCE / 2).await;
    let restarted = served.second(Upkeep::default()).await;

    let statuses = served.at_once(&[through(&restarted, &access)]).await;

    assert_eq!(statuses, [200]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_no_credential_of_a_closed_run_once_forgotten(pool: PgPool) {
    let served = served(&pool).await;
    served.open("r1", &api_key(), None).await;
    served.close("r1").await;
    let run = RunId("r1".to_owned());

    ModelGateway::forget(&served.meter, &run).await.unwrap();

    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM gateway_leases")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_the_runs_left_behind_once_settled(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let left = served.open("left", &api_key(), None).await;
    let active = served.open("active", &api_key(), None).await;
    let runs = [RunId("active".to_owned())];

    served.leases.settle_all_but(&runs).await.unwrap();

    assert_eq!(served.at_once(&[left]).await, [401]);
    assert_eq!(served.at_once(&[active]).await, [200]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn sends_no_credential_to_a_url_its_lease_was_not_opened_with(pool: PgPool) {
    let served = served(&pool).await;
    let endpoint = model(ModelAccess::OpenaiCompatible {
        base_url: "http://endpoint.example/v1".to_owned(),
        key: Some(Secret::new("endpoint-key")),
    });
    let access = served.open("r1", &endpoint, None).await;
    sqlx::query("UPDATE gateway_leases SET base_url = $1")
        .bind(served.provider.uri())
        .execute(&pool)
        .await
        .unwrap();

    let answer = served
        .client
        .post(format!("{}/chat/completions", access.base_url))
        .bearer_auth(access.token.expose())
        .json(&json!({"model": "claude-test", "messages": []}))
        .send()
        .await
        .unwrap();

    assert_eq!(answer.status(), 503);
    assert_eq!(served.provider.received_requests().await.unwrap().len(), 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_token_limit_past_what_any_model_writes(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic(&served.provider).await;
    let access = served.open("r1", &api_key(), None).await;
    let mut body = messages("claude-test");
    body["max_tokens"] = json!(u64::MAX);

    let answer = served.call(&access, &body).await;

    assert_eq!(answer.status(), 400);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn stops_in_time_with_a_call_still_under_way(pool: PgPool) {
    let served = served(&pool).await;
    answers_anthropic_after(&served.provider, Duration::from_mins(5)).await;
    let store = Leases::new(as_component(&pool, Component::Gateway).await);
    let gateway = Gateway::new(&store, key()).unwrap().with_anthropic(
        &served.provider.uri(),
        Upkeep {
            drain: Duration::from_millis(200),
            ..Upkeep::default()
        },
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let stop = CancellationToken::new();
    let serving = tokio::spawn(serve_runs(
        listener,
        gateway,
        stop.clone().cancelled_owned(),
    ));
    let access = through(&url, &served.open("r1", &api_key(), None).await);
    served
        .call_under_way(&access, &messages("claude-test"))
        .await;
    stop.cancel();

    let stopped = tokio::time::timeout(Duration::from_secs(30), serving).await;

    assert!(matches!(stopped, Ok(Ok(Ok(())))));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lets_a_run_it_serves_call_while_unknown_tokens_take_every_lookup(pool: PgPool) {
    let store = Leases::new(as_component(&pool, Component::Gateway).await);
    let gateway = Gateway::new(&store, key()).unwrap();
    let leases = leases(&pool, "http://gateway").await;
    let access = leases.open(&opening("r1", &api_key(), None)).await.unwrap();
    follow(&pool, "r1", Duration::ZERO).await;
    gateway
        .call(access.token.expose())
        .await
        .unwrap()
        .end(false)
        .await;
    let _lookups = gateway.inner.lookups.acquire_many(4).await.unwrap();

    let call = gateway.call(access.token.expose()).await;

    assert!(call.is_ok());
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_nothing_of_a_token_no_run_has(pool: PgPool) {
    let store = Leases::new(as_component(&pool, Component::Gateway).await);
    let gateway = Gateway::new(&store, key()).unwrap();

    let calls = tokio::join!(gateway.call("made-up"), gateway.call("made-up"));

    assert!(matches!(calls, (Err(_), Err(_))));
    assert!(gateway.inner.runs.lock().unwrap().is_empty());
    assert!(gateway.inner.known.lock().unwrap().is_empty());
}
