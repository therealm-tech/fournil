//! The workspace's forge connections. A credential goes in and never comes out: the forge is
//! asked what it is before anything is saved, and the answers say what it said, never the
//! credential. A GitLab instance must be one the operator allows.

#[cfg(test)]
mod tests;

use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use aide::transform::TransformOperation;
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use domain::connection::{
    CheckFailure, ConnectionCheck as _, ConnectionKind, CredentialFacts, GITHUB_URL, warning_due,
};
use domain::secret::Secret;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::connections::{Connection, ConnectionError, NewConnection, Replacement};
use store_postgres::credentials::SealingKey;
use store_postgres::workspaces::WorkspaceRole;
use uuid::Uuid;
use validator::Validate;

use super::shared::{Page, PageQuery, Time, body};
use super::workspaces::named;
use super::{SCHEME_SESSION, TAG_FORGE_CONNECTIONS, from_ui, problem, read};
use crate::access::Seat;
use crate::auth::limiter::{CHECK_WINDOW, CHECKS_PER_ACCOUNT, CHECKS_PER_WORKSPACE};
use crate::error::ApiError;
use crate::models::base_url;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ForgeConnectionKindResponse {
    /// A GitHub fine-grained personal access token, on github.com. Pull requests come from its
    /// owner, who then cannot approve them: a bot account's token is best.
    GithubToken,
    /// A GitLab access token with the `api` scope, on the instance at `url`: a project or
    /// group access token preferably, which acts as a bot.
    GitlabToken,
}

impl From<ConnectionKind> for ForgeConnectionKindResponse {
    fn from(kind: ConnectionKind) -> Self {
        match kind {
            ConnectionKind::GithubToken => Self::GithubToken,
            ConnectionKind::GitlabToken => Self::GitlabToken,
        }
    }
}

impl From<ForgeConnectionKindResponse> for ConnectionKind {
    fn from(kind: ForgeConnectionKindResponse) -> Self {
        match kind {
            ForgeConnectionKindResponse::GithubToken => Self::GithubToken,
            ForgeConnectionKindResponse::GitlabToken => Self::GitlabToken,
        }
    }
}

/// A connection, never with its credential.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForgeConnectionResponse {
    pub id: String,
    pub name: String,
    pub kind: ForgeConnectionKindResponse,
    /// The forge's web address.
    pub url: String,
    /// The account the credential acts as, as the forge said when last asked.
    pub account: String,
    /// The scopes GitLab grants the token; GitHub tells none of a fine-grained token.
    pub scopes: Vec<String>,
    /// Absent for a credential that never expires.
    pub expires_at: Option<Time>,
    /// 14 within 14 days of the expiry, 3 within 3 days or past it; absent before.
    pub expires_within_days: Option<u8>,
    /// When fournil last asked the forge about the credential: at its creation, then every
    /// hour.
    pub checked_at: Time,
    /// Why the forge refused the credential when last asked; absent while it serves.
    pub unusable_reason: Option<String>,
    /// Absent once that account is gone.
    pub creator_id: Option<String>,
    pub created_at: Time,
    pub updated_at: Time,
}

impl ForgeConnectionResponse {
    fn new(connection: Connection, now: jiff::Timestamp) -> Self {
        Self {
            id: connection.id.to_string(),
            name: connection.name,
            kind: connection.kind.into(),
            url: connection.url,
            account: connection.account,
            scopes: connection.scopes,
            expires_at: connection.expires_at.map(Time),
            expires_within_days: connection
                .expires_at
                .and_then(|at| warning_due(at, now, None)),
            checked_at: Time(connection.checked_at),
            unusable_reason: connection.unusable_reason,
            creator_id: connection.created_by.map(|id| id.to_string()),
            created_at: Time(connection.created_at),
            updated_at: Time(connection.updated_at),
        }
    }
}

#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateForgeConnectionRequest {
    /// Unique in the workspace.
    #[validate(length(max = 80), custom(function = named))]
    pub name: String,
    pub kind: ForgeConnectionKindResponse,
    /// A GitLab token's, which needs it: the instance, `https://` to a host the operator
    /// allows. GitHub tokens reach github.com and take none.
    #[validate(length(max = 2000))]
    pub url: Option<String>,
    /// The token. Never returned.
    #[validate(length(min = 1, max = 4096, message = "between 1 and 4096 characters"))]
    pub credential: String,
}

impl std::fmt::Debug for CreateForgeConnectionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateForgeConnectionRequest")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// What changes; a field left out keeps its value. Its kind and its forge never change.
#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateForgeConnectionRequest {
    #[validate(length(max = 80), custom(function = named))]
    pub name: Option<String>,
    /// Replaces the stored token, such as one renewed before it expires; left out, the stored
    /// one stays. Never returned.
    #[validate(length(min = 1, max = 4096, message = "between 1 and 4096 characters"))]
    pub credential: Option<String>,
}

impl std::fmt::Debug for UpdateForgeConnectionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateForgeConnectionRequest")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForgeConnectionPath {
    pub connection_id: Uuid,
}

fn key(state: &AppState) -> Result<&SealingKey, ApiError> {
    state
        .models()
        .key
        .as_ref()
        .ok_or(ApiError::NoCredentialsKey)
}

impl From<ConnectionError> for ApiError {
    fn from(error: ConnectionError) -> Self {
        match error {
            ConnectionError::NameTaken => Self::NameTaken,
            ConnectionError::Credential(error) => {
                tracing::warn!(%error, "cannot seal a forge credential");
                Self::Unavailable
            }
            ConnectionError::Store(error) => error.into(),
        }
    }
}

/// The forge's web address for `kind`: github.com, or the GitLab instance `url` names.
fn forge_url(
    state: &AppState,
    kind: ConnectionKind,
    url: Option<&str>,
) -> Result<String, ApiError> {
    match (kind, url) {
        (ConnectionKind::GithubToken, None) => Ok(GITHUB_URL.to_owned()),
        (ConnectionKind::GithubToken, Some(_)) => Err(ApiError::field(
            "url",
            "a GitHub token reaches github.com and takes none",
        )),
        (ConnectionKind::GitlabToken, None) => {
            Err(ApiError::field("url", "a GitLab token needs its instance"))
        }
        (ConnectionKind::GitlabToken, Some(value)) => {
            let url = base_url(value, &state.config().allowed_hosts)
                .map_err(|error| ApiError::field("url", error.to_string()))?;
            Ok(url.as_str().trim_end_matches('/').to_owned())
        }
    }
}

/// What the forge says of `credential`, or which field to fix, as often as the account and
/// the workspace may.
async fn prove(
    state: &AppState,
    seat: &Seat,
    kind: ConnectionKind,
    url: &str,
    credential: &Secret,
) -> Result<CredentialFacts, ApiError> {
    let (user, workspace) = (seat.caller.user.id, seat.workspace.id);
    state
        .models()
        .checks
        .check(user, workspace, jiff::Timestamp::now())
        .map_err(|wait| {
            tracing::info!(%user, %workspace, "refused a forge credential check: too many");
            ApiError::TooManyChecks(wait)
        })?;
    match state.models().forges.check(kind, url, credential).await {
        Ok(facts) => Ok(facts),
        Err(CheckFailure::Refused(reason)) => Err(ApiError::field("credential", reason)),
        Err(CheckFailure::Unreachable(reason)) => {
            tracing::info!(%workspace, url, reason, "a forge did not answer a credential check");
            Err(ApiError::Forge)
        }
    }
}

async fn list_connections(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ForgeConnectionResponse>>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    page.validate()?;
    let connections = state
        .auth()?
        .accounts()
        .connections()
        .connections(seat.workspace.id, page.window())
        .await?;
    let now = jiff::Timestamp::now();
    Ok(Json(page.answer(connections, |c| {
        ForgeConnectionResponse::new(c, now)
    })))
}

async fn create_connection(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<CreateForgeConnectionRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ForgeConnectionResponse>), ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let key = key(&state)?;
    let request = body(request)?;
    let kind = ConnectionKind::from(request.kind);
    let url = forge_url(&state, kind, request.url.as_deref())?;
    let credential = Secret::new(request.credential.trim());
    let facts = prove(&state, &seat, kind, &url, &credential).await?;
    let connection = auth
        .accounts()
        .connections()
        .create(
            key,
            seat.workspace.id,
            NewConnection {
                name: request.name.trim(),
                kind,
                url: &url,
                credential: &credential,
                facts: &facts,
                checked_at: jiff::Timestamp::now(),
                created_by: seat.caller.user.id,
            },
        )
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        connection = %connection.id,
        ?kind,
        url,
        "created a forge connection"
    );
    Ok((
        StatusCode::CREATED,
        Json(ForgeConnectionResponse::new(
            connection,
            jiff::Timestamp::now(),
        )),
    ))
}

async fn connection(state: &AppState, seat: &Seat, id: Uuid) -> Result<Connection, ApiError> {
    state
        .auth()?
        .accounts()
        .connections()
        .connection(seat.workspace.id, id)
        .await?
        .ok_or_else(|| ApiError::NotFound("forge connection".into()))
}

async fn get_connection(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ForgeConnectionPath>,
) -> Result<Json<ForgeConnectionResponse>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    let connection = connection(&state, &seat, path.connection_id).await?;
    Ok(Json(ForgeConnectionResponse::new(
        connection,
        jiff::Timestamp::now(),
    )))
}

async fn update_connection(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ForgeConnectionPath>,
    headers: HeaderMap,
    request: Result<Json<UpdateForgeConnectionRequest>, JsonRejection>,
) -> Result<Json<ForgeConnectionResponse>, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let key = key(&state)?;
    let request = body(request)?;
    let current = connection(&state, &seat, path.connection_id).await?;
    let credential = request.credential.as_deref().map(|c| Secret::new(c.trim()));
    let facts = match &credential {
        Some(credential) => {
            if current.kind == ConnectionKind::GitlabToken {
                forge_url(&state, current.kind, Some(&current.url))?;
            }
            Some(prove(&state, &seat, current.kind, &current.url, credential).await?)
        }
        None => None,
    };
    let replacement = credential
        .as_ref()
        .zip(facts.as_ref())
        .map(|(credential, facts)| Replacement {
            credential,
            facts,
            checked_at: jiff::Timestamp::now(),
        });
    let connection = auth
        .accounts()
        .connections()
        .update(
            key,
            seat.workspace.id,
            current.id,
            request.name.as_deref().map(str::trim),
            replacement,
        )
        .await?
        .ok_or_else(|| ApiError::NotFound("forge connection".into()))?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        connection = %connection.id,
        credential_replaced = credential.is_some(),
        "changed a forge connection"
    );
    Ok(Json(ForgeConnectionResponse::new(
        connection,
        jiff::Timestamp::now(),
    )))
}

async fn delete_connection(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ForgeConnectionPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    auth.accounts()
        .connections()
        .delete(seat.workspace.id, path.connection_id)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        connection = %path.connection_id,
        "deleted a forge connection"
    );
    Ok(StatusCode::NO_CONTENT)
}

const CHANGE: &str = "`forbidden` for a member or a viewer, `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";
const SAVE: &str = "`invalid`: a field of the wrong shape, a GitLab `url` that is not \
                    `https://` to a host and port the operator allows, or a `credential` the \
                    forge refused or that fournil cannot use: a GitHub token that is not \
                    fine-grained, a GitLab token without the `api` scope, revoked or no longer \
                    active. Nothing is saved.";

fn too_many_checks() -> String {
    format!(
        "`too-many-checks`, with `Retry-After` in seconds: the account asked for \
         {CHECKS_PER_ACCOUNT} credential checks in {} minutes, or the workspace's admins for \
         {CHECKS_PER_WORKSPACE}, model providers included.",
        CHECK_WINDOW.as_mins()
    )
}

fn create_docs(op: TransformOperation<'_>) -> TransformOperation<'_> {
    let op = op
        .tag(TAG_FORGE_CONNECTIONS)
        .summary("Create a forge connection")
        .description(
            "Owners and admins. The forge is asked first what the token is: the account it \
             acts as, its scopes and its expiry. The token is encrypted and never returned.",
        )
        .security_requirement(SCHEME_SESSION)
        .response::<201, Json<ForgeConnectionResponse>>();
    let op = problem::<403>(op, CHANGE);
    let op = problem::<422>(op, SAVE);
    let op = problem::<409>(
        op,
        "`no-credentials-key`: the operator has set no `model_providers.public_key_file`. \
         `name-taken`: another connection has this name.",
    );
    let op = problem::<502>(op, "`forge-unavailable`: the forge did not answer.");
    problem::<429>(op, &too_many_checks())
}

fn update_docs(op: TransformOperation<'_>) -> TransformOperation<'_> {
    let op = op
        .tag(TAG_FORGE_CONNECTIONS)
        .summary("Change a forge connection")
        .description(
            "Owners and admins. A field left out keeps its value: without `credential`, the \
             stored token stays, since it is never shown. A new token is checked first, and \
             its expiry warnings start again.",
        )
        .security_requirement(SCHEME_SESSION);
    let op = problem::<403>(op, CHANGE);
    let op = problem::<422>(op, SAVE);
    let op = problem::<409>(op, "`no-credentials-key`, `name-taken`.");
    let op = problem::<502>(op, "`forge-unavailable`: the forge did not answer.");
    problem::<429>(op, &too_many_checks())
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/workspaces/{workspaceSlug}/forge-connections",
            get_with(list_connections, |op| {
                read(
                    op.tag(TAG_FORGE_CONNECTIONS)
                        .summary("List the forge connections")
                        .description("Owners and admins. By name. Never with a credential."),
                )
            })
            .post_with(create_connection, create_docs),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/forge-connections/{connectionId}",
            get_with(get_connection, |op| {
                read(
                    op.tag(TAG_FORGE_CONNECTIONS)
                        .summary("Read a forge connection")
                        .description("Owners and admins. Never with its credential."),
                )
            })
            .patch_with(update_connection, update_docs)
            .delete_with(delete_connection, |op| {
                problem::<403>(
                    op.tag(TAG_FORGE_CONNECTIONS)
                        .summary("Delete a forge connection")
                        .description(
                            "Owners and admins. Its credential goes with it. 204 for one gone \
                             already.",
                        )
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    CHANGE,
                )
            }),
        )
}
