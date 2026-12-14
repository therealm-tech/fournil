use aide::axum::ApiRouter;
use aide::axum::routing::post_with;
use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use jiff::{SignedDuration, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::TAG_TOKENS;
use super::shared::Time;
use crate::access::{Gate, Identities, Session};
use crate::auth::bearer_token;
use crate::error::{ApiError, ProblemResponse};
use crate::state::AppState;

const DEFAULT_DAYS: i32 = 30;

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateTokenRequest {
    /// Days until the token expires.
    #[validate(range(min = 1, max = 90))]
    #[serde(default = "default_days")]
    #[schemars(range(min = 1, max = 90), default = "default_days")]
    pub expires_in_days: i32,
}

fn default_days() -> i32 {
    DEFAULT_DAYS
}

impl Default for CreateTokenRequest {
    fn default() -> Self {
        Self {
            expires_in_days: DEFAULT_DAYS,
        }
    }
}

/// A token just created. Nothing keeps it: this answer is the only one to show it.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenResponse {
    /// Sent as `Authorization: Bearer <token>`.
    pub token: String,
    /// What the operator lists in `revoked_tokens` to refuse it.
    pub id: String,
    pub expires_at: Time,
    /// The session's identities, which the token proves until it expires.
    pub identities: Vec<TokenIdentityResponse>,
}

impl std::fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenResponse")
            .field("token", &"***")
            .field("id", &self.id)
            .field("expires_at", &self.expires_at)
            .field("identities", &self.identities)
            .finish()
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenIdentityResponse {
    pub forge_id: String,
    pub account_id: String,
    pub login: String,
}

/// Signs a token with the session's identities. Refused to a request carrying a token, which
/// could otherwise renew itself forever, and to any page but the UI's own: an allowed origin
/// reads the API with the session, but does not get a credential outliving it.
async fn create_token(
    State(state): State<AppState>,
    Identities(identities): Identities,
    Session(session): Session,
    headers: HeaderMap,
    body: Result<Option<Json<CreateTokenRequest>>, JsonRejection>,
) -> Result<(StatusCode, Json<TokenResponse>), ApiError> {
    let site = match state.gate() {
        Gate::Forge(site) => site,
        #[cfg(test)]
        Gate::As(_) => return Err(ApiError::TokensDisabled),
        Gate::Open => return Err(ApiError::TokensDisabled),
    };
    let tokens = site.tokens().ok_or(ApiError::TokensDisabled)?;
    if !site.same_origin(&headers) {
        tracing::info!("refused to create an API token for a page other than the UI's");
        return Err(ApiError::CrossSite);
    }
    if bearer_token(&headers).is_some() {
        tracing::info!("refused to create an API token from a token");
        return Err(ApiError::SessionRequired);
    }
    if session.is_none() || identities.is_empty() {
        return Err(ApiError::Unauthenticated);
    }
    let request = body
        .map_err(|rejection| match rejection {
            JsonRejection::JsonDataError(error) => ApiError::InvalidBody(error.body_text()),
            other => ApiError::BadRequest(other.body_text()),
        })?
        .map_or_else(CreateTokenRequest::default, |Json(request)| request);
    request.validate()?;
    let minted = tokens.mint(
        &identities,
        Timestamp::now(),
        SignedDuration::from_hours(i64::from(request.expires_in_days) * 24),
    );
    tracing::info!(
        token_id = %minted.id,
        forges = identities.len(),
        expires = %minted.expires,
        "created an API token"
    );
    Ok((
        StatusCode::CREATED,
        Json(TokenResponse {
            token: minted.token.expose().to_owned(),
            id: minted.id.to_string(),
            expires_at: Time(minted.expires),
            identities: identities
                .into_iter()
                .map(|i| TokenIdentityResponse {
                    forge_id: i.forge.0,
                    account_id: i.id.to_string(),
                    login: i.login,
                })
                .collect(),
        }),
    ))
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new().api_route(
        "/tokens",
        post_with(create_token, |op| {
            let op = op
                .tag(TAG_TOKENS)
                .summary("Create an API token")
                .description(
                    "Signs a token holding the session's identities, one per forge: log in to \
                     every forge the token must cover first. The token is shown in this answer \
                     only: fournil stores none, so there is nothing to read back and no \
                     `Location`. It expires after `expiresInDays`, 30 by default; before that, \
                     only the operator refuses it, by its `id`, or the forge, by taking the \
                     account's access away.",
                )
                .security_requirement(super::SCHEME_SESSION)
                .response::<201, Json<TokenResponse>>()
                .response_with::<401, Json<ProblemResponse>, _>(|r| r.description("No session."))
                .response_with::<403, Json<ProblemResponse>, _>(|r| {
                    r.description(
                        "`tokens-disabled` when the UI runs without `--session-key-file`, \
                         `cross-site` for any page but the UI's own, allowed origins \
                         included, `session-required` for a request carrying a bearer token.",
                    )
                })
                .response_with::<422, Json<ProblemResponse>, _>(|r| {
                    r.description("`expiresInDays` outside 1 to 90, or not an integer.")
                });
            optional_body(op)
        }),
    )
}

/// aide documents the body of an `Option<Json<_>>` as required.
fn optional_body(
    mut op: aide::transform::TransformOperation<'_>,
) -> aide::transform::TransformOperation<'_> {
    if let Some(aide::openapi::ReferenceOr::Item(body)) = &mut op.inner_mut().request_body {
        body.required = false;
    }
    op
}
