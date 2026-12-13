use aide::axum::ApiRouter;
use aide::axum::routing::{delete_with, get_with};
use axum::Json;
use schemars::JsonSchema;
use serde::Serialize;

use super::TAG_SESSION;
use crate::error::ApiError;

/// Who the caller is on each forge, and where they can log in to see more.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionResponse {
    pub auth: AuthModeResponse,
    /// One per forge the caller logged in to, or presented a token of.
    pub identities: Vec<IdentityResponse>,
    pub forges: Vec<ForgeResponse>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthModeResponse {
    /// Each repository shows to the people who can read it on its forge.
    Forge,
    /// The UI listens on loopback with no login: everything shows.
    None,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IdentityResponse {
    pub forge_id: String,
    pub login: String,
}

/// A configured forge.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForgeResponse {
    pub id: String,
    pub kind: ForgeKindResponse,
    pub url: String,
    /// Where a browser starts the login, absent when the operator set no OAuth client for
    /// this forge.
    pub login_url: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKindResponse {
    Github,
    Gitlab,
}

async fn session() -> Result<Json<SessionResponse>, ApiError> {
    Err(ApiError::NotImplemented)
}

async fn log_out() -> Result<axum::http::StatusCode, ApiError> {
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
    ApiRouter::new().api_route(
        "/session",
        get_with(session, |op| {
            op.tag(TAG_SESSION)
                .summary("Read the caller's session")
                .description("Answers for anyone, logged in or not: it lists where to log in.")
        })
        .merge(delete_with(log_out, |op| {
            op.tag(TAG_SESSION)
                .summary("Log out of every forge")
                .description(
                    "Drops the session cookie. A request with a forge token has nothing to \
                     log out of.",
                )
                .response::<204, ()>()
        })),
    )
}
