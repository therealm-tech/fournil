//! The gateway's HTTP side: the provider paths pi calls, each forwarded with the provider's
//! credential once the run's token, its model and its budget allow it, and its answer streamed
//! back through a meter.

use std::io;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, RawQuery, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::usage::{Dialect, Meter};
use crate::{AnthropicAuth, CallGuard, Gateway, Upstream};

/// Where the gateway is served, under the listener the runs reach.
pub const PATH: &str = "/models";
pub(crate) const ANTHROPIC_PATH: &str = "/anthropic";
pub(crate) const OPENAI_PATH: &str = "/openai";
/// The largest request a run may send: a long conversation with its images.
const MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;
/// How many pieces of an answer wait for a slow client before the gateway waits too.
const PENDING_CHUNKS: usize = 64;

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

/// The gateway's routes, under [`PATH`]. They forward the providers' own API, which is theirs to
/// document: nothing here belongs in fournil's `OpenAPI`.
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
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .with_state(gateway)
}

async fn anthropic(
    State(gateway): State<Gateway>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward(&gateway, Dialect::Anthropic, query, &headers, body)
        .await
        .unwrap_or_else(|refusal| refusal.into_response(Dialect::Anthropic))
}

async fn openai(State(gateway): State<Gateway>, headers: HeaderMap, body: Bytes) -> Response {
    forward(&gateway, Dialect::Openai, None, &headers, body)
        .await
        .unwrap_or_else(|refusal| refusal.into_response(Dialect::Openai))
}

/// Why the gateway answers a call itself.
#[derive(Debug)]
enum Refusal {
    Unauthorized,
    BudgetSpent,
    Invalid(&'static str),
    WrongModel(String),
    Unreachable,
}

impl Refusal {
    fn status(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::BudgetSpent => StatusCode::FORBIDDEN,
            Self::Invalid(_) | Self::WrongModel(_) => StatusCode::BAD_REQUEST,
            Self::Unreachable => StatusCode::BAD_GATEWAY,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Unauthorized => "the run's token is unknown or no longer valid".to_owned(),
            Self::BudgetSpent => "the run spent its budget".to_owned(),
            Self::Invalid(why) => (*why).to_owned(),
            Self::WrongModel(model) => format!("the run may only call its own model, not {model}"),
            Self::Unreachable => "the model provider cannot be reached".to_owned(),
        }
    }

    /// The refusal in the error shape of the provider the engine expects.
    fn into_response(self, dialect: Dialect) -> Response {
        let kind = match self {
            Self::Unauthorized => "authentication_error",
            Self::BudgetSpent => "permission_error",
            Self::Invalid(_) | Self::WrongModel(_) => "invalid_request_error",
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

/// The request body as the provider gets it, once it is checked to call the run's model.
fn checked_body(dialect: Dialect, model: &str, body: &Bytes) -> Result<(Bytes, bool), Refusal> {
    let mut request: Value =
        serde_json::from_slice(body).map_err(|_| Refusal::Invalid("the body is not JSON"))?;
    let object = request
        .as_object_mut()
        .ok_or(Refusal::Invalid("the body is not a JSON object"))?;
    match object.get("model").and_then(Value::as_str) {
        Some(requested) if requested == model => {}
        requested => {
            return Err(Refusal::WrongModel(
                requested.unwrap_or("no model").to_owned(),
            ));
        }
    }
    let stream = object.get("stream").and_then(Value::as_bool) == Some(true);
    match dialect {
        // The provider would answer with another model, at another price.
        Dialect::Anthropic if object.contains_key("fallbacks") => {
            Err(Refusal::Invalid("a run may not ask for fallback models"))
        }
        // A stream reports its usage only when asked to.
        Dialect::Openai if stream => {
            object.insert("stream_options".to_owned(), json!({"include_usage": true}));
            let rewritten = serde_json::to_vec(&request)
                .map_err(|_| Refusal::Invalid("the body cannot be forwarded"))?;
            Ok((Bytes::from(rewritten), stream))
        }
        Dialect::Anthropic | Dialect::Openai => Ok((body.clone(), stream)),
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
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Response, Refusal> {
    let lease = token(headers)
        .and_then(|token| gateway.lease(token))
        .ok_or(Refusal::Unauthorized)?;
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
    let request_bytes = body.len();
    let (body, stream) = checked_body(dialect, &lease.model, &body)?;
    let call = lease.call();
    let answer = upstream_request(gateway, &lease.upstream, query.as_deref(), headers, body)
        .send()
        .await
        .map_err(|error| {
            tracing::warn!(run = %lease.run, %error, "the model provider cannot be reached");
            Refusal::Unreachable
        })?;
    let status = answer.status();
    tracing::debug!(run = %lease.run, %status, stream, "model call answered");
    // A provider bills no call it refused.
    let meter = status
        .is_success()
        .then(|| Meter::new(dialect, stream, request_bytes));
    let mut response = Response::builder().status(status.as_u16());
    if let Some(headers) = response.headers_mut() {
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
    }
    let (sender, receiver) = mpsc::channel(PENDING_CHUNKS);
    tokio::spawn(pump(answer, meter, sender, call));
    let body = futures_util::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|chunk| (chunk, receiver))
    });
    response
        .body(Body::from_stream(body))
        .map_err(|_| Refusal::Unreachable)
}

/// Passes the answer on to the run while the meter reads it, and reads it to its end even
/// once the run stopped listening, since the provider bills it whole.
async fn pump(
    answer: reqwest::Response,
    mut meter: Option<Meter>,
    sender: mpsc::Sender<io::Result<Bytes>>,
    call: CallGuard,
) {
    let lease = call.lease();
    let mut client = Some(sender);
    let mut chunks = answer.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        match chunk {
            Ok(bytes) => {
                if let Some(meter) = &mut meter {
                    meter.feed(&bytes);
                    if let Some(used) = meter.charge(lease.prices.as_ref()) {
                        lease.charge(used);
                    }
                }
                if let Some(sender) = &client
                    && sender.send(Ok(bytes)).await.is_err()
                {
                    tracing::debug!(run = %lease.run, "the run left a call under way, reading its answer to the end");
                    client = None;
                }
            }
            Err(error) => {
                tracing::warn!(run = %lease.run, %error, "the model provider's answer broke off");
                if let Some(sender) = &client {
                    let _ = sender.send(Err(io::Error::other(error))).await;
                }
                break;
            }
        }
    }
    if let Some(meter) = &mut meter {
        meter.finish();
        if let Some(used) = meter.charge(lease.prices.as_ref()) {
            lease.charge(used);
        }
    }
    drop(call);
}
