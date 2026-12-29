use aide::axum::ApiRouter;
use aide::axum::routing::{delete_with, get_with};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use jiff::{SignedDuration, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::accounts::{ApiToken, NewToken};
use uuid::Uuid;
use validator::Validate;

use super::shared::{Page, PageQuery, Time, body};
use super::{TAG_TOKENS, from_ui, problem};
use crate::access::Browser;
use crate::auth::token;
use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateTokenRequest {
    /// What the token is for, for its owner to recognize it.
    #[validate(length(min = 1, max = 100))]
    pub name: String,
    /// Days until the token expires.
    #[validate(range(min = 1, max = 90))]
    #[schemars(range(min = 1, max = 90))]
    pub expires_in_days: i32,
    /// The one workspace it reads, under the caller's role there.
    pub workspace_id: Uuid,
    /// Whether it creates tickets there too, if that role may.
    #[serde(default)]
    pub creates_tickets: bool,
}

/// A token just created. Fournil keeps only its SHA-256: this answer is the only one to show
/// it.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedTokenResponse {
    /// Sent as `Authorization: Bearer <token>`.
    pub token: String,
    pub id: String,
    pub name: String,
    pub workspace_id: String,
    pub creates_tickets: bool,
    pub created_at: Time,
    pub expires_at: Time,
}

impl std::fmt::Debug for CreatedTokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreatedTokenResponse")
            .field("id", &self.id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// An API token of the caller's, without its secret.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenResponse {
    pub id: String,
    pub name: String,
    /// The one workspace it reads.
    pub workspace_id: String,
    /// Whether it creates tickets there too.
    pub creates_tickets: bool,
    pub created_at: Time,
    pub expires_at: Time,
    /// Within a minute.
    pub last_used_at: Option<Time>,
}

impl From<ApiToken> for TokenResponse {
    fn from(token: ApiToken) -> Self {
        Self {
            id: token.id.to_string(),
            name: token.name,
            workspace_id: token.workspace_id.to_string(),
            creates_tickets: token.creates_tickets,
            created_at: Time(token.created_at),
            expires_at: Time(token.expires_at),
            last_used_at: token.last_used_at.map(Time),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenPath {
    pub token_id: Uuid,
}

/// Creates a token of the caller's account. Refused to an API token, which could otherwise
/// renew itself forever, and to any page but the UI's own: an allowed origin reads the API
/// with the session, but does not get a credential outliving it.
async fn create_token(
    State(state): State<AppState>,
    Browser(caller): Browser,
    headers: HeaderMap,
    request: Result<Json<CreateTokenRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<CreatedTokenResponse>), ApiError> {
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let drawn = token::draw(token::PREFIX).map_err(|_| ApiError::Unavailable)?;
    let now = Timestamp::now();
    let expires = now + SignedDuration::from_hours(i64::from(request.expires_in_days) * 24);
    let created = auth
        .accounts()
        .create_token(
            caller.user.id,
            &NewToken {
                workspace_id: request.workspace_id,
                name: request.name.trim(),
                creates_tickets: request.creates_tickets,
                expires_at: expires,
            },
            &drawn.digest,
            now,
        )
        .await?
        .ok_or_else(|| ApiError::NotFound("workspace".into()))?;
    tracing::info!(
        token_id = %created.id,
        user = %caller.user.id,
        workspace = %created.workspace_id,
        creates_tickets = created.creates_tickets,
        %expires,
        "created an API token"
    );
    Ok((
        StatusCode::CREATED,
        Json(CreatedTokenResponse {
            token: drawn.secret.expose().to_owned(),
            id: created.id.to_string(),
            name: created.name,
            workspace_id: created.workspace_id.to_string(),
            creates_tickets: created.creates_tickets,
            created_at: Time(created.created_at),
            expires_at: Time(created.expires_at),
        }),
    ))
}

async fn tokens(
    State(state): State<AppState>,
    Browser(caller): Browser,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<TokenResponse>>, ApiError> {
    page.validate()?;
    let auth = state.auth()?;
    let tokens = auth
        .accounts()
        .tokens_of(caller.user.id, Timestamp::now(), page.window())
        .await?;
    Ok(Json(page.answer(tokens, TokenResponse::from)))
}

async fn revoke_token(
    State(state): State<AppState>,
    Browser(caller): Browser,
    Path(path): Path<TokenPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let auth = from_ui(&state, &headers)?;
    auth.accounts()
        .delete_token(caller.user.id, path.token_id)
        .await?;
    tracing::info!(token_id = %path.token_id, user = %caller.user.id, "revoked an API token");
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/tokens",
            get_with(tokens, |op| {
                problem::<403>(
                    op.tag(TAG_TOKENS)
                        .summary("List the caller's API tokens")
                        .description("The unexpired ones, oldest first.")
                        .security_requirement(super::SCHEME_SESSION),
                    "`session-required`: an API token asked.",
                )
            })
            .post_with(create_token, |op| {
                let op = op
                    .tag(TAG_TOKENS)
                    .summary("Create an API token")
                    .description(
                        "A token reads one workspace, under its owner's role there, until it \
                         expires, its owner revokes it or leaves the workspace, or an admin \
                         removes its owner from the workspace or deactivates them. With \
                         `createsTickets`, it also opens tickets there. A new \
                         password leaves it working. The answer shows it once: fournil keeps \
                         only its SHA-256, so there is nothing to read back.",
                    )
                    .security_requirement(super::SCHEME_SESSION)
                    .response::<201, Json<CreatedTokenResponse>>();
                let op = problem::<403>(
                    op,
                    "`cross-site` for any page but the UI's own, allowed origins included, \
                     `session-required` for an API token.",
                );
                let op =
                    problem::<404>(op, "`not-found`: the caller is no member of `workspaceId`.");
                problem::<422>(op, "`name` empty, or `expiresInDays` outside 1 to 90.")
            }),
        )
        .api_route(
            "/tokens/{tokenId}",
            delete_with(revoke_token, |op| {
                problem::<403>(
                    op.tag(TAG_TOKENS)
                        .summary("Revoke an API token")
                        .description(
                            "Answers 204 for a token that is not the caller's or is gone \
                             already, and changes nothing then.",
                        )
                        .security_requirement(super::SCHEME_SESSION)
                        .response::<204, ()>(),
                    "`cross-site` or `session-required`.",
                )
            }),
        )
}
