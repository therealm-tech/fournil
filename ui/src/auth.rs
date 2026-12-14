//! The browser's login flow on each forge, OAuth with `state` and PKCE. It redirects instead
//! of answering JSON, so it stays out of the API's reference.

use axum::Router;
use axum::extract::{Path, Query};
use axum::routing::get;
use serde::Deserialize;

use crate::error::ApiError;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginQuery {
    /// A path of the UI to come back to, never another origin.
    return_to: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// Redirects to the forge's authorization page.
async fn log_in(
    Path(_forge_id): Path<String>,
    Query(_): Query<LoginQuery>,
) -> Result<(), ApiError> {
    Err(ApiError::NotImplemented)
}

/// Where the forge sends the browser back: adds the identity to the session cookie, then
/// redirects to `returnTo`.
async fn callback(
    Path(_forge_id): Path<String>,
    Query(_): Query<CallbackQuery>,
) -> Result<(), ApiError> {
    Err(ApiError::NotImplemented)
}

pub fn routes() -> Router {
    Router::new()
        .route("/auth/{forgeId}/login", get(log_in))
        .route("/auth/{forgeId}/callback", get(callback))
}
