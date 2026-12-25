//! The gateway's HTTP side: the provider paths pi calls, each forwarded with the provider's
//! credential once the run's token, its model and its budget allow it, and its answer streamed
//! back through a meter.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{RawQuery, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use domain::run::ModelApi;
use domain::secret::Secret;
use futures_util::StreamExt as _;
use serde_json::json;
use store_postgres::leases::Reserved;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::call::{Call, CallRefusal};
use crate::request::{self, Rejection};
use crate::usage::{self, Dialect, Meter};
use crate::{Gateway, PATH};

pub(crate) const ANTHROPIC_PATH: &str = "/anthropic";
pub(crate) const OPENAI_PATH: &str = "/openai";
/// The largest request a run may send: the largest Anthropic takes.
const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;
/// How many pieces of an answer wait for the run to read them.
const PENDING_CHUNKS: usize = 64;
/// How long the answer waits for a run that stopped reading it before going on without it.
const CLIENT_PATIENCE: Duration = Duration::from_secs(10);
/// How long a run may take to send a request's body.
const BODY_DEADLINE: Duration = Duration::from_secs(30);
/// The request bodies all runs together may have the gateway hold at once, in MiB: reading,
/// checking and forwarding one takes about three times its size.
pub(crate) const BODIES_MIB: usize = 128;
const MIB: usize = 1024 * 1024;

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

/// Serves `gateway` to the runs on `listener` until `shutdown`, then waits a while for its calls
/// under way, which it renews to the end.
///
/// # Errors
///
/// The listener fails.
pub async fn serve_runs(
    listener: tokio::net::TcpListener,
    gateway: Gateway,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let stop = CancellationToken::new();
    let _stops_the_upkeep = stop.clone().drop_guard();
    tokio::spawn(gateway.clone().renew_calls(stop.clone()));
    tokio::spawn(gateway.clone().end_expired_calls(stop));
    let tasks = &gateway.inner.tasks;
    let stopping = CancellationToken::new();
    let stopped = stopping.clone();
    let drained = async {
        let served = axum::serve(listener, router(gateway.clone()))
            .with_graceful_shutdown(async move {
                shutdown.await;
                stopped.cancel();
            })
            .await;
        tasks.close();
        tasks.wait().await;
        served
    };
    let overdue = async {
        stopping.cancelled().await;
        tokio::time::sleep(gateway.inner.upkeep.drain).await;
    };
    tokio::select! {
        served = drained => served,
        () = overdue => {
            tracing::warn!(
                calls = tasks.len(),
                "stopping with calls under way: another replica bills what they reserved"
            );
            Ok(())
        }
    }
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
    /// Calls under way hold what is left to spend, or the run's are too many.
    Busy,
    Rejected(Rejection),
    TooLarge,
    TooSlow,
    Unreachable,
    /// The run's lease cannot be read or written, or its credential does not open.
    Unavailable,
}

impl From<CallRefusal> for Refusal {
    fn from(refusal: CallRefusal) -> Self {
        match refusal {
            CallRefusal::Unknown => Self::Unauthorized,
            CallRefusal::TooMany => Self::Busy,
            CallRefusal::Prices(_) | CallRefusal::Store(_) => {
                tracing::warn!(
                    error = &refusal as &dyn std::error::Error,
                    "cannot let a call in"
                );
                Self::Unavailable
            }
        }
    }
}

impl Refusal {
    fn status(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::BudgetSpent => StatusCode::FORBIDDEN,
            Self::Busy => StatusCode::TOO_MANY_REQUESTS,
            Self::Rejected(_) => StatusCode::BAD_REQUEST,
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::TooSlow => StatusCode::REQUEST_TIMEOUT,
            Self::Unreachable => StatusCode::BAD_GATEWAY,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Unauthorized => "the run's token is unknown or no longer valid".to_owned(),
            Self::BudgetSpent => "the run spent its budget".to_owned(),
            Self::Busy => "calls under way hold the rest of the run's budget".to_owned(),
            Self::Rejected(Rejection::Invalid(why)) => (*why).to_owned(),
            Self::Rejected(Rejection::Unsupported(what)) => format!("a run may not send {what}"),
            Self::Rejected(Rejection::WrongModel(model)) => {
                format!("the run may only call its own model, not {model}")
            }
            Self::TooLarge => format!("a request holds {} MiB at most", MAX_REQUEST_BYTES / MIB),
            Self::TooSlow => "the request's body came too slowly".to_owned(),
            Self::Unreachable => "the model provider cannot be reached".to_owned(),
            Self::Unavailable => "the gateway cannot serve the run".to_owned(),
        }
    }

    /// The refusal in the error shape of the provider the engine expects.
    fn into_response(self, dialect: Dialect) -> Response {
        let kind = match self {
            Self::Unauthorized => "authentication_error",
            Self::BudgetSpent => "permission_error",
            Self::Busy => "rate_limit_error",
            Self::Rejected(_) | Self::TooLarge | Self::TooSlow => "invalid_request_error",
            Self::Unreachable | Self::Unavailable => "api_error",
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

/// The body of a run's request, held to [`MAX_REQUEST_BYTES`] and [`BODY_DEADLINE`], with the
/// share of [`BODIES_MIB`] it takes, which waits for other runs' bodies when they hold it all.
async fn read_body(
    body: Body,
    bodies: &Arc<Semaphore>,
) -> Result<(Vec<u8>, OwnedSemaphorePermit), Refusal> {
    let read = async {
        let mut chunks = body.into_data_stream();
        let mut read = Vec::new();
        let mut held = Arc::clone(bodies)
            .acquire_owned()
            .await
            .map_err(|_| Refusal::Unreachable)?;
        let mut held_mib = 1;
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|_| Refusal::TooSlow)?;
            if read.len() + chunk.len() > MAX_REQUEST_BYTES {
                return Err(Refusal::TooLarge);
            }
            read.extend_from_slice(&chunk);
            let needed = read.len().div_ceil(MIB);
            if needed > held_mib {
                let more = u32::try_from(needed - held_mib).map_err(|_| Refusal::TooLarge)?;
                held.merge(
                    Arc::clone(bodies)
                        .acquire_many_owned(more)
                        .await
                        .map_err(|_| Refusal::Unreachable)?,
                );
                held_mib = needed;
            }
        }
        Ok((read, held))
    };
    tokio::time::timeout(BODY_DEADLINE, read)
        .await
        .map_err(|_| Refusal::TooSlow)?
}

fn upstream_request(
    gateway: &Gateway,
    call: &Call,
    credential: Option<&Secret>,
    query: Option<&str>,
    headers: HeaderMap,
    body: Bytes,
) -> reqwest::RequestBuilder {
    let anthropic = &gateway.inner.anthropic;
    let url = match (call.api(), query) {
        (ModelApi::Openai, _) => {
            format!("{}/chat/completions", call.base_url().unwrap_or_default())
        }
        (_, Some(query)) => format!("{anthropic}/v1/messages?{query}"),
        (_, None) => format!("{anthropic}/v1/messages"),
    };
    let request = gateway.inner.client.post(url).headers(headers).body(body);
    match (call.api(), credential) {
        (_, None) => request,
        (ModelApi::Anthropic, Some(key)) => request.header("x-api-key", key.expose()),
        (ModelApi::ClaudeSubscription | ModelApi::Openai, Some(token)) => {
            request.bearer_auth(token.expose())
        }
    }
}

async fn forward(
    gateway: &Gateway,
    dialect: Dialect,
    query: Option<String>,
    request: Request,
) -> Result<Response, Refusal> {
    let (parts, body) = request.into_parts();
    let token = token(&parts.headers).ok_or(Refusal::Unauthorized)?;
    let mut call = gateway.call(token).await?;
    match admitted(
        gateway,
        dialect,
        query.as_deref(),
        &parts.headers,
        body,
        &call,
    )
    .await
    {
        Ok((upstream, meter)) => {
            let (answered, answer) = oneshot::channel();
            call.sent();
            gateway
                .inner
                .tasks
                .spawn(call_provider(upstream, meter, call, answered));
            respond(answer.await.map_err(|_| Refusal::Unreachable)??)
        }
        Err(refusal) => {
            call.end(false).await;
            Err(refusal)
        }
    }
}

/// The request to forward and what reads its answer, once the run's lease allows the call and
/// holds what it may use.
async fn admitted(
    gateway: &Gateway,
    dialect: Dialect,
    query: Option<&str>,
    headers: &HeaderMap,
    body: Body,
    call: &Call,
) -> Result<(reqwest::RequestBuilder, Meter), Refusal> {
    let route_matches = match call.api() {
        ModelApi::Anthropic | ModelApi::ClaudeSubscription => dialect == Dialect::Anthropic,
        ModelApi::Openai => dialect == Dialect::Openai,
    };
    if !route_matches {
        return Err(Refusal::Unauthorized);
    }
    if call.spent() {
        tracing::debug!(run = call.run(), "refusing a call past the run's budget");
        return Err(Refusal::BudgetSpent);
    }
    let headers = request::forwarded_headers(dialect, headers).map_err(Refusal::Rejected)?;
    let (body, held) = read_body(body, &gateway.inner.bodies).await?;
    let checked = request::checked(dialect, call.model(), &body).map_err(Refusal::Rejected)?;
    drop(body);
    drop(held);
    let credential = call.credential().map_err(|error| {
        tracing::error!(run = call.run(), %error, "cannot open the credential of the run's lease");
        Refusal::Unavailable
    })?;
    let request_bytes = checked.body.len();
    let reservation = usage::reservation(call.prices(), request_bytes, checked.max_output);
    let reserved = call.reserve(reservation).await.map_err(|error| {
        tracing::warn!(run = call.run(), %error, "cannot reserve what a call may use");
        Refusal::Unavailable
    })?;
    match reserved {
        Reserved::Yes => {}
        Reserved::Closed => return Err(Refusal::Unauthorized),
        Reserved::Spent => return Err(Refusal::BudgetSpent),
        Reserved::Held => {
            tracing::debug!(
                run = call.run(),
                "holding back a call its budget cannot cover beside the calls under way"
            );
            return Err(Refusal::Busy);
        }
    }
    let upstream = upstream_request(
        gateway,
        call,
        credential.as_ref(),
        query,
        headers,
        checked.body,
    );
    Ok((upstream, Meter::new(dialect, checked.stream, request_bytes)))
}

fn respond((status, headers, chunks): Answer) -> Result<Response, Refusal> {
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
    meter: Meter,
    call: Call,
    answered: oneshot::Sender<Result<Answer, Refusal>>,
) {
    let cut = call.cut();
    // Ended elsewhere, it was billed what it reserved.
    let Some(sent) = cut.run_until_cancelled(upstream.send()).await else {
        call.end(true).await;
        return;
    };
    let answer = match sent {
        Ok(answer) => answer,
        Err(error) => {
            tracing::warn!(run = call.run(), %error, "the model provider cannot be reached");
            // Past the connection, the provider may have read the request and answered it, and
            // bill it whole: a call that took too long to answer would otherwise cost nothing.
            call.end(!error.is_connect()).await;
            let _ = answered.send(Err(Refusal::Unreachable));
            return;
        }
    };
    let status = StatusCode::from_u16(answer.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    tracing::debug!(run = call.run(), %status, "model call answered");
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
    pump(answer, meter, client, call, cut).await;
}

async fn charge(meter: &mut Meter, call: &mut Call) {
    if let Some(used) = meter.charge(call.prices()) {
        call.charge(used).await;
    }
}

/// Passes the answer on to the run while the meter reads it, and reads it to its end even
/// once the run stopped listening, or stopped reading.
async fn pump(
    answer: reqwest::Response,
    mut meter: Option<Meter>,
    mut client: Option<mpsc::Sender<io::Result<Bytes>>>,
    mut call: Call,
    cut: CancellationToken,
) {
    let mut chunks = answer.bytes_stream();
    loop {
        let Some(chunk) = cut.run_until_cancelled(chunks.next()).await else {
            call.end(true).await;
            return;
        };
        match chunk {
            Some(Ok(bytes)) => {
                if let Some(meter) = &mut meter {
                    meter.feed(&bytes);
                    charge(meter, &mut call).await;
                }
                if let Some(sender) = &client
                    && sender
                        .send_timeout(Ok(bytes), CLIENT_PATIENCE)
                        .await
                        .is_err()
                {
                    tracing::debug!(
                        run = call.run(),
                        "the run stopped reading a call under way, reading its answer to the end"
                    );
                    client = None;
                }
            }
            Some(Err(error)) => {
                tracing::warn!(run = call.run(), %error, "the model provider's answer broke off, billing what the call reserved");
                if let Some(meter) = &mut meter {
                    meter.finish();
                    charge(meter, &mut call).await;
                }
                call.end(true).await;
                if let Some(sender) = &client {
                    let _ = sender.try_send(Err(io::Error::other(error)));
                }
                return;
            }
            None => break,
        }
    }
    if let Some(meter) = &mut meter {
        meter.finish();
        charge(meter, &mut call).await;
    }
    // Before the answer ends for the run, whose next call then finds nothing held.
    call.end(false).await;
    drop(client);
}
