use aide::axum::ApiRouter;
use aide::axum::routing::{delete_with, get_with};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use domain::repo::ForgeKind;
use schemars::JsonSchema;
use serde::Serialize;

use super::TAG_SESSION;
use crate::AuthMode;
use crate::access::{Gate, Identities, Session, Token};
use crate::auth::cookie;
use crate::error::ApiError;
use crate::state::AppState;

/// Who the caller is on each forge, and where they can log in to see more.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionResponse {
    pub auth: AuthModeResponse,
    /// One per forge the caller logged in to.
    pub identities: Vec<IdentityResponse>,
    pub forges: Vec<ForgeResponse>,
    /// Whether `POST /api/v1/tokens` creates API tokens: only with the UI's
    /// `--session-key-file`.
    pub can_create_tokens: bool,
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
    /// The account's immutable id on its forge.
    pub account_id: String,
    /// Absent for a caller proving the identity with an API token, which holds the account's
    /// id only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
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

async fn session(
    State(state): State<AppState>,
    Identities(identities): Identities,
    Token(token): Token,
) -> Result<Json<SessionResponse>, ApiError> {
    let site = match state.gate() {
        Gate::Forge(site) => Some(site),
        #[cfg(test)]
        Gate::As(_) => None,
        Gate::Open => None,
    };
    let forges = state
        .config()
        .forges
        .iter()
        .map(|(id, forge)| ForgeResponse {
            id: id.0.clone(),
            kind: match forge.kind() {
                ForgeKind::Github => ForgeKindResponse::Github,
                ForgeKind::Gitlab => ForgeKindResponse::Gitlab,
            },
            url: forge.web_url().to_owned(),
            login_url: site.and_then(|s| s.login_url(id)),
        })
        .collect();
    let auth = match state.auth() {
        AuthMode::Forge => AuthModeResponse::Forge,
        AuthMode::None => AuthModeResponse::None,
    };
    let identities = identities
        .into_iter()
        .map(|i| IdentityResponse {
            forge_id: i.forge.0,
            account_id: i.id.to_string(),
            login: token.is_none().then_some(i.login),
        })
        .collect();
    Ok(Json(SessionResponse {
        auth,
        identities,
        forges,
        can_create_tokens: site.is_some_and(|s| s.tokens().is_some()),
    }))
}

/// Revokes the session and drops its cookie, unless a page of another site asks:
/// `SameSite=Lax` keeps the cookie off such a request already, and the `Origin` check holds
/// where it does not.
async fn log_out(
    State(state): State<AppState>,
    Session(session): Session,
    headers: HeaderMap,
) -> Result<(StatusCode, HeaderMap), ApiError> {
    let mut cleared = HeaderMap::new();
    if let Gate::Forge(site) = state.gate() {
        if !site.same_site(&headers) {
            tracing::info!("refused a logout from another site");
            return Err(ApiError::CrossSite);
        }
        if let Some(session) = &session {
            site.revoke(session);
        }
        cookie::clear(&mut cleared, site.session_scope());
        tracing::debug!("logged out");
    }
    Ok((StatusCode::NO_CONTENT, cleared))
}

pub fn routes() -> ApiRouter<AppState> {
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
                .description("Drops the session cookie and revokes the session.")
                .response::<204, ()>()
                .response_with::<403, Json<crate::error::ProblemResponse>, _>(|r| {
                    r.description("A page of another site asked.")
                })
        })),
    )
}
