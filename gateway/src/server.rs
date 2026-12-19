//! The gateway's HTTP side: the provider paths pi calls, each forwarded with the provider's
//! credential once the run's token, its model and its budget allow it, and its answer streamed
//! back through a meter.

use std::io;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{RawQuery, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::usage::{self, Dialect, Meter};
use crate::{AnthropicAuth, CallGuard, CallRefusal, Gateway, Upstream};

/// Where the gateway is served, under the listener the runs reach.
pub const PATH: &str = "/models";
pub(crate) const ANTHROPIC_PATH: &str = "/anthropic";
pub(crate) const OPENAI_PATH: &str = "/openai";
/// The largest request a run may send: the largest Anthropic takes.
const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;
/// How many pieces of an answer wait for the run to read them.
const PENDING_CHUNKS: usize = 64;
/// How long the answer waits for a run that stopped reading it before going on without it.
const CLIENT_PATIENCE: Duration = Duration::from_secs(10);
/// The output a call reserves when it sets no limit of its own.
const DEFAULT_MAX_OUTPUT: u64 = 32_768;
/// What a request may not ask of the provider: features billed beside the tokens the gateway
/// counts, or answered by another model.
const ANTHROPIC_REFUSED: &[&str] = &[
    "fallbacks",
    "mcp_servers",
    "container",
    "service_tier",
    "speed",
    "inference_geo",
];
const OPENAI_REFUSED: &[&str] = &["service_tier", "web_search_options"];
/// The tools a run may declare: its own, which run on its side and cost only tokens.
const ANTHROPIC_TOOLS: &[&str] = &["custom"];
const OPENAI_TOOLS: &[&str] = &["function", "custom"];

/// What a run's request never carries to the provider: the run's own token, what belongs to
/// one connection, and an `accept-encoding` that would compress the answer the meter reads.
const DROPPED_REQUEST_HEADERS: &[&str] = &[
    "authorization",
    "x-api-key",
    "proxy-authorization",
    "cookie",
    "host",
    "content-length",
    "accept-encoding",
    "connection",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-real-ip",
];
const DROPPED_RESPONSE_HEADERS: &[&str] = &[
    "content-length",
    "content-encoding",
    "connection",
    "keep-alive",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Serves `gateway` to the runs on `listener` until `shutdown`.
///
/// # Errors
///
/// The listener fails.
pub async fn serve_runs(
    listener: tokio::net::TcpListener,
    gateway: Gateway,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router(gateway))
        .with_graceful_shutdown(shutdown)
        .await
}

/// The gateway's routes, under [`PATH`]. They forward the providers' own API, which is theirs to
/// document: nothing here belongs in fournil's `OpenAPI`.
pub fn router(gateway: Gateway) -> Router {
    Router::new()
        .route(
            &format!("{PATH}{ANTHROPIC_PATH}/v1/messages"),
            post(anthropic),
        )
        .route(
            &format!("{PATH}{OPENAI_PATH}/chat/completions"),
            post(openai),
        )
        .with_state(gateway)
}

async fn anthropic(
    State(gateway): State<Gateway>,
    RawQuery(query): RawQuery,
    request: Request,
) -> Response {
    forward(&gateway, Dialect::Anthropic, query, request)
        .await
        .unwrap_or_else(|refusal| refusal.into_response(Dialect::Anthropic))
}

async fn openai(State(gateway): State<Gateway>, request: Request) -> Response {
    forward(&gateway, Dialect::Openai, None, request)
        .await
        .unwrap_or_else(|refusal| refusal.into_response(Dialect::Openai))
}

/// Why the gateway answers a call itself.
#[derive(Debug)]
enum Refusal {
    Unauthorized,
    BudgetSpent,
    /// The run's other calls under way hold the rest of its budget, or are too many.
    Busy,
    Invalid(&'static str),
    Unpriced(&'static str),
    WrongModel(String),
    Unreachable,
}

impl Refusal {
    fn status(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::BudgetSpent => StatusCode::FORBIDDEN,
            Self::Busy => StatusCode::TOO_MANY_REQUESTS,
            Self::Invalid(_) | Self::Unpriced(_) | Self::WrongModel(_) => StatusCode::BAD_REQUEST,
            Self::Unreachable => StatusCode::BAD_GATEWAY,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Unauthorized => "the run's token is unknown or no longer valid".to_owned(),
            Self::BudgetSpent => "the run spent its budget".to_owned(),
            Self::Busy => "the run's other calls under way hold the rest of its budget".to_owned(),
            Self::Invalid(why) => (*why).to_owned(),
            Self::Unpriced(what) => format!("a run may not ask for {what}"),
            Self::WrongModel(model) => format!("the run may only call its own model, not {model}"),
            Self::Unreachable => "the model provider cannot be reached".to_owned(),
        }
    }

    /// The refusal in the error shape of the provider the engine expects.
    fn into_response(self, dialect: Dialect) -> Response {
        let kind = match self {
            Self::Unauthorized => "authentication_error",
            Self::BudgetSpent => "permission_error",
            Self::Busy => "rate_limit_error",
            Self::Invalid(_) | Self::Unpriced(_) | Self::WrongModel(_) => "invalid_request_error",
            Self::Unreachable => "api_error",
        };
        let body = match dialect {
            Dialect::Anthropic => json!({
                "type": "error",
                "error": {"type": kind, "message": self.message()},
            }),
            Dialect::Openai => json!({"error": {"type": kind, "message": self.message()}}),
        };
        (self.status(), axum::Json(body)).into_response()
    }
}

/// The run's token, as pi sends it to either provider.
fn token(headers: &HeaderMap) -> Option<&str> {
    if let Some(key) = headers.get("x-api-key") {
        return key.to_str().ok();
    }
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// A request checked to call the run's model and nothing billed beside its tokens.
struct Checked {
    /// The request as the gateway read it, so the provider reads nothing else.
    body: Bytes,
    stream: bool,
    max_output: u64,
}

fn checked_body(dialect: Dialect, model: &str, body: &Bytes) -> Result<Checked, Refusal> {
    let mut request: Value =
        serde_json::from_slice(body).map_err(|_| Refusal::Invalid("the body is not JSON"))?;
    let object = request
        .as_object_mut()
        .ok_or(Refusal::Invalid("the body is not a JSON object"))?;
    // A provider that matches keys regardless of case would read a model the gateway did not.
    if object.keys().any(|key| {
        ["model", "stream"]
            .iter()
            .any(|name| key != name && key.eq_ignore_ascii_case(name))
    }) {
        return Err(Refusal::Invalid("the body names its model or stream twice"));
    }
    match object.get("model").and_then(Value::as_str) {
        Some(requested) if requested == model => {}
        requested => {
            return Err(Refusal::WrongModel(
                requested.unwrap_or("no model").to_owned(),
            ));
        }
    }
    let stream = match object.get("stream") {
        None => false,
        Some(Value::Bool(stream)) => *stream,
        Some(_) => return Err(Refusal::Invalid("stream is not a boolean")),
    };
    let (refused, tools) = match dialect {
        Dialect::Anthropic => (ANTHROPIC_REFUSED, ANTHROPIC_TOOLS),
        Dialect::Openai => (OPENAI_REFUSED, OPENAI_TOOLS),
    };
    if let Some(field) = refused.iter().find(|field| object.contains_key(**field)) {
        return Err(Refusal::Unpriced(field));
    }
    if !declared_tools(object).all(|tool| tool_allowed(tool, tools)) {
        return Err(Refusal::Unpriced("a tool the provider runs"));
    }
    let max_output = match dialect {
        Dialect::Anthropic => object.get("max_tokens").and_then(Value::as_u64),
        Dialect::Openai => object
            .get("max_completion_tokens")
            .or_else(|| object.get("max_tokens"))
            .and_then(Value::as_u64),
    }
    .unwrap_or(DEFAULT_MAX_OUTPUT);
    // A stream reports its usage only when asked to.
    if dialect == Dialect::Openai && stream {
        object.insert("stream_options".to_owned(), json!({"include_usage": true}));
    }
    let body = serde_json::to_vec(&request)
        .map_err(|_| Refusal::Invalid("the body cannot be forwarded"))?;
    Ok(Checked {
        body: Bytes::from(body),
        stream,
        max_output,
    })
}

/// The tools a request declares: in its list, and those an Anthropic system message adds on
/// the way.
fn declared_tools(request: &serde_json::Map<String, Value>) -> impl Iterator<Item = &Value> {
    let listed = request
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let added = request
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|message| message.get("content")?.as_array())
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_addition"))
        .map(|block| {
            block
                .get("tool")
                .and_then(|tool| tool.get("definition"))
                .unwrap_or(&Value::Null)
        });
    listed.chain(added)
}

fn tool_allowed(tool: &Value, types: &[&str]) -> bool {
    match tool.get("type") {
        None => tool.is_object(),
        Some(kind) => kind.as_str().is_some_and(|kind| types.contains(&kind)),
    }
}

fn upstream_request(
    gateway: &Gateway,
    upstream: &Upstream,
    query: Option<&str>,
    headers: &HeaderMap,
    body: Bytes,
) -> reqwest::RequestBuilder {
    let url = match upstream {
        Upstream::Anthropic { base_url, .. } => match query {
            Some(query) => format!("{base_url}/v1/messages?{query}"),
            None => format!("{base_url}/v1/messages"),
        },
        Upstream::Openai { base_url, .. } => format!("{base_url}/chat/completions"),
    };
    let mut forwarded = reqwest::header::HeaderMap::new();
    for (name, value) in headers {
        if !DROPPED_REQUEST_HEADERS.contains(&name.as_str()) {
            forwarded.append(name.clone(), value.clone());
        }
    }
    let request = gateway.client().post(url).headers(forwarded).body(body);
    match upstream {
        Upstream::Anthropic {
            auth: AnthropicAuth::ApiKey(key),
            ..
        } => request.header("x-api-key", key.expose()),
        Upstream::Anthropic {
            auth: AnthropicAuth::Subscription(token),
            ..
        } => request.bearer_auth(token.expose()),
        Upstream::Openai { key: Some(key), .. } => request.bearer_auth(key.expose()),
        Upstream::Openai { key: None, .. } => request,
    }
}

async fn forward(
    gateway: &Gateway,
    dialect: Dialect,
    query: Option<String>,
    request: Request,
) -> Result<Response, Refusal> {
    let (parts, body) = request.into_parts();
    let mut call = token(&parts.headers)
        .ok_or(Refusal::Unauthorized)
        .and_then(|token| {
            gateway.call(token).map_err(|refusal| match refusal {
                CallRefusal::Unknown => Refusal::Unauthorized,
                CallRefusal::TooMany => Refusal::Busy,
            })
        })?;
    let lease = call.lease();
    let route_matches = matches!(
        (&lease.upstream, dialect),
        (Upstream::Anthropic { .. }, Dialect::Anthropic)
            | (Upstream::Openai { .. }, Dialect::Openai)
    );
    if !route_matches {
        return Err(Refusal::Unauthorized);
    }
    if lease.spent() {
        tracing::debug!(run = %lease.run, "refusing a call past the run's budget");
        return Err(Refusal::BudgetSpent);
    }
    let body = axum::body::to_bytes(body, MAX_REQUEST_BYTES)
        .await
        .map_err(|_| Refusal::Invalid("the body is too large or broke off"))?;
    let checked = checked_body(dialect, &lease.model, &body)?;
    drop(body);
    let reservation = usage::reservation(
        lease.prices.as_ref(),
        checked.body.len(),
        checked.max_output,
    );
    if !call.reserve(reservation) {
        let lease = call.lease();
        tracing::debug!(run = %lease.run, "refusing a call its budget cannot hold");
        return Err(if lease.spent() {
            Refusal::BudgetSpent
        } else {
            Refusal::Busy
        });
    }
    let request_bytes = checked.body.len();
    let upstream = upstream_request(
        gateway,
        &call.lease().upstream,
        query.as_deref(),
        &parts.headers,
        checked.body,
    );
    let (answered, answer) = oneshot::channel();
    tokio::spawn(call_provider(
        upstream,
        Meter::new(dialect, checked.stream, request_bytes),
        call,
        answered,
    ));
    let (status, headers, chunks) = answer.await.map_err(|_| Refusal::Unreachable)??;
    let mut response = Response::builder().status(status);
    if let Some(response_headers) = response.headers_mut() {
        *response_headers = headers;
    }
    let body = futures_util::stream::unfold(chunks, |mut chunks| async move {
        chunks.recv().await.map(|chunk| (chunk, chunks))
    });
    response
        .body(Body::from_stream(body))
        .map_err(|_| Refusal::Unreachable)
}

type Answer = (StatusCode, HeaderMap, mpsc::Receiver<io::Result<Bytes>>);

/// Makes the call and meters its answer to the end, whether the run still waits for it or not:
/// the provider bills a call the run hung up on all the same.
async fn call_provider(
    upstream: reqwest::RequestBuilder,
    mut meter: Meter,
    mut call: CallGuard,
    answered: oneshot::Sender<Result<Answer, Refusal>>,
) {
    let mut closed = call.lease().closed();
    let sent = tokio::select! {
        sent = upstream.send() => sent,
        _ = closed.wait_for(|closed| *closed) => return,
    };
    let answer = match sent {
        Ok(answer) => answer,
        Err(error) => {
            tracing::warn!(run = %call.lease().run, %error, "the model provider cannot be reached");
            // Past the connection, the provider may have read the request, and bill it.
            if !error.is_connect() {
                meter.finish();
                charge(&mut meter, &mut call);
            }
            let _ = answered.send(Err(Refusal::Unreachable));
            return;
        }
    };
    let status = StatusCode::from_u16(answer.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    tracing::debug!(run = %call.lease().run, %status, "model call answered");
    // A provider bills no call it refused.
    let meter = status.is_success().then_some(meter);
    let mut headers = HeaderMap::new();
    for (name, value) in answer.headers() {
        if !DROPPED_RESPONSE_HEADERS.contains(&name.as_str())
            && let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_ref()),
                HeaderValue::from_bytes(value.as_bytes()),
            )
        {
            headers.append(name, value);
        }
    }
    let (sender, receiver) = mpsc::channel(PENDING_CHUNKS);
    let client = answered
        .send(Ok((status, headers, receiver)))
        .is_ok()
        .then_some(sender);
    pump(answer, meter, client, call, closed).await;
}

fn charge(meter: &mut Meter, call: &mut CallGuard) {
    if let Some(used) = meter.charge(call.lease().prices.as_ref()) {
        call.charge(used);
    }
}

/// Passes the answer on to the run while the meter reads it, and reads it to its end even
/// once the run stopped listening, or stopped reading.
async fn pump(
    answer: reqwest::Response,
    mut meter: Option<Meter>,
    mut client: Option<mpsc::Sender<io::Result<Bytes>>>,
    mut call: CallGuard,
    mut closed: tokio::sync::watch::Receiver<bool>,
) {
    let mut chunks = answer.bytes_stream();
    loop {
        let chunk = tokio::select! {
            chunk = chunks.next() => chunk,
            // The run was charged what the call reserved when it closed.
            _ = closed.wait_for(|closed| *closed) => return,
        };
        match chunk {
            Some(Ok(bytes)) => {
                if let Some(meter) = &mut meter {
                    meter.feed(&bytes);
                    charge(meter, &mut call);
                }
                if let Some(sender) = &client
                    && sender
                        .send_timeout(Ok(bytes), CLIENT_PATIENCE)
                        .await
                        .is_err()
                {
                    tracing::debug!(run = %call.lease().run, "the run stopped reading a call under way, reading its answer to the end");
                    client = None;
                }
            }
            Some(Err(error)) => {
                tracing::warn!(run = %call.lease().run, %error, "the model provider's answer broke off");
                if let Some(sender) = &client {
                    let _ = sender.try_send(Err(io::Error::other(error)));
                }
                break;
            }
            None => break,
        }
    }
    if let Some(meter) = &mut meter {
        meter.finish();
        charge(meter, &mut call);
    }
}
