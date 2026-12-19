//! The control API fournil drives `fournil gateway` with: it lets a run in, reads what the run
//! used, and closes it. Every call carries the control token as a bearer.

use std::time::Duration;

use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use domain::budget::{Tokens, Usage};
use domain::ports::gateway::ModelGateway as _;
use domain::run::{RunId, Usd};
use domain::secret::Secret;

use crate::wire::{Known, Open, Opened};
use crate::{Digest, Gateway, digest};

/// The fewest bytes a control token holds.
pub const CONTROL_TOKEN_BYTES: usize = 32;
/// How long a read of a run's usage waits for a change before answering that there is none.
pub(crate) const POLL: Duration = Duration::from_secs(25);

#[derive(Clone)]
struct Control {
    gateway: Gateway,
    token: Digest,
}

/// The control API of `gateway`, which admits the bearers of `token` alone.
pub fn control_router(gateway: Gateway, token: &Secret) -> Router {
    let control = Control {
        gateway,
        token: digest(token.expose()),
    };
    Router::new()
        .route("/runs/{run}", put(open).delete(close))
        .route("/runs/{run}/usage", get(usage))
        .layer(middleware::from_fn_with_state(
            control.clone(),
            authenticate,
        ))
        .with_state(control)
}

/// Compares digests, so that the time a comparison takes says nothing of the token.
async fn authenticate(State(control): State<Control>, request: Request, next: Next) -> Response {
    let bearer = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if bearer.is_some_and(|token| digest(token) == control.token) {
        next.run(request).await
    } else {
        tracing::warn!("a control call without the control token");
        StatusCode::UNAUTHORIZED.into_response()
    }
}

async fn open(
    State(control): State<Control>,
    Path(run): Path<String>,
    Json(open): Json<Open>,
) -> Response {
    let (model, budget) = open.into_run();
    match control.gateway.admit(&RunId(run), &model, budget) {
        Ok(access) => (StatusCode::CREATED, Json(Opened::from(access))).into_response(),
        Err(error) => (StatusCode::CONFLICT, error.to_string()).into_response(),
    }
}

/// What the run used, once it differs from what the caller knows; `204` when it does not
/// within [`POLL`], `404` once the run is closed.
async fn usage(
    State(control): State<Control>,
    Path(run): Path<String>,
    Query(known): Query<Known>,
) -> Response {
    let run = RunId(run);
    if !control.gateway.is_open(&run) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let known = Usage {
        tokens: Tokens(known.tokens),
        cost: known.cost.map(Usd),
    };
    match tokio::time::timeout(POLL, control.gateway.used(&run, known)).await {
        Ok(usage) => Json(usage).into_response(),
        Err(_) => StatusCode::NO_CONTENT.into_response(),
    }
}

/// What the run used, once its calls under way ended; `404` for a run the gateway does not
/// know, which it may have lost on a restart.
async fn close(State(control): State<Control>, Path(run): Path<String>) -> Response {
    match control.gateway.release(&RunId(run)).await {
        Some(usage) => Json(usage).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
