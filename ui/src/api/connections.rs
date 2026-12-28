//! The workspace's forge connections. A credential goes in and never comes out: the forge is
//! asked what it is before anything is saved, and the answers say what it said, never the
//! credential. A GitLab instance must be one the operator allows. A GitHub App comes from the
//! code GitHub's manifest flow hands back, which fournil turns into the app's private key.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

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
use store_postgres::limits::CountError;
use store_postgres::repositories::Candidate;
use store_postgres::workspaces::WorkspaceRole;
use uuid::Uuid;
use validator::Validate;

use super::repositories::UsageResponse;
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
    /// A GitHub App the workspace created for itself through GitHub's manifest flow, on
    /// github.com: its pull requests come from the app, which people then review.
    GithubApp,
}

impl From<ConnectionKind> for ForgeConnectionKindResponse {
    fn from(kind: ConnectionKind) -> Self {
        match kind {
            ConnectionKind::GithubToken => Self::GithubToken,
            ConnectionKind::GitlabToken => Self::GitlabToken,
            ConnectionKind::GithubApp => Self::GithubApp,
        }
    }
}

impl From<ForgeConnectionKindResponse> for ConnectionKind {
    fn from(kind: ForgeConnectionKindResponse) -> Self {
        match kind {
            ForgeConnectionKindResponse::GithubToken => Self::GithubToken,
            ForgeConnectionKindResponse::GitlabToken => Self::GitlabToken,
            ForgeConnectionKindResponse::GithubApp => Self::GithubApp,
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
    /// The account the credential acts as, as the forge said when last asked; a GitHub App's
    /// slug.
    pub account: String,
    /// Where a GitHub App is installed on the accounts whose repositories it reaches; absent
    /// for a token.
    pub install_url: Option<String>,
    /// The scopes GitLab grants the token; GitHub tells none of a fine-grained token.
    pub scopes: Vec<String>,
    /// Absent for a credential that never expires.
    pub expires_at: Option<Time>,
    /// 14 within 14 days of the expiry, 3 within 3 days or past it; absent before.
    pub expires_within_days: Option<u8>,
    /// When fournil last asked the forge about the credential: at its creation, then every
    /// hour.
    pub checked_at: Time,
    /// When fournil last listed the repositories the credential reaches; absent until it does.
    pub listed_at: Option<Time>,
    /// Why the forge refused the credential when last asked; absent while it serves.
    pub unusable_reason: Option<String>,
    /// How many of its attached repositories go to another connection of the workspace when it is
    /// deleted; the others are detached.
    pub switchable_repositories: u32,
    /// Absent once that account is gone.
    pub creator_id: Option<String>,
    pub created_at: Time,
    pub updated_at: Time,
}

impl ForgeConnectionResponse {
    fn new(connection: Connection, switchable: &BTreeMap<Uuid, u32>, now: jiff::Timestamp) -> Self {
        let install_url = install_url(&connection);
        Self {
            switchable_repositories: switchable.get(&connection.id).copied().unwrap_or_default(),
            id: connection.id.to_string(),
            name: connection.name,
            kind: connection.kind.into(),
            url: connection.url,
            install_url,
            account: connection.account,
            scopes: connection.scopes,
            expires_at: connection.expires_at.map(Time),
            expires_within_days: connection
                .expires_at
                .and_then(|at| warning_due(at, now, None)),
            checked_at: Time(connection.checked_at),
            listed_at: connection.listed_at.map(Time),
            unusable_reason: connection.unusable_reason,
            creator_id: connection.created_by.map(|id| id.to_string()),
            created_at: Time(connection.created_at),
            updated_at: Time(connection.updated_at),
        }
    }
}

/// GitHub's page installing the app, built from its slug only when the slug is one GitHub gives.
fn install_url(connection: &Connection) -> Option<String> {
    let slug = &connection.account;
    let plain = slug
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    (connection.kind == ConnectionKind::GithubApp && plain)
        .then(|| format!("{GITHUB_URL}/apps/{slug}/installations/new"))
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
    /// A token's: the token. Never returned.
    #[validate(length(min = 1, max = 4096, message = "between 1 and 4096 characters"))]
    pub credential: Option<String>,
    /// A GitHub App's: the `code` GitHub's manifest flow handed back, within the hour, once.
    #[validate(length(min = 1, max = 100, message = "between 1 and 100 characters"))]
    pub manifest_code: Option<String>,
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
    /// Replaces the stored token, such as one renewed before it expires, or a GitHub App's
    /// private key, in PEM; left out, the stored one stays. Never returned.
    #[validate(length(min = 1, max = 8192, message = "between 1 and 8192 characters"))]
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

/// A repository a connection's credential reaches.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReachableRepositoryResponse {
    /// `owner/name` on GitHub, `group/subgroup/project` on GitLab.
    pub path: String,
    /// Whether the credential's account administers it, which managing it takes.
    pub administered: bool,
    /// What the workspace attached it for already; absent when it did not.
    pub attached_as: Option<UsageResponse>,
    /// Whether another workspace manages it: this one may still attach it as context.
    pub managed_elsewhere: bool,
}

impl From<Candidate> for ReachableRepositoryResponse {
    fn from(candidate: Candidate) -> Self {
        Self {
            path: candidate.path,
            administered: candidate.administered,
            attached_as: candidate.attached_as.map(Into::into),
            managed_elsewhere: candidate.managed_elsewhere,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReachableRepositoriesQuery {
    /// Matches part of the path, case ignored.
    pub q: Option<String>,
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
        (ConnectionKind::GithubToken | ConnectionKind::GithubApp, None) => {
            Ok(GITHUB_URL.to_owned())
        }
        (ConnectionKind::GithubToken | ConnectionKind::GithubApp, Some(_)) => Err(ApiError::field(
            "url",
            "a GitHub connection reaches github.com and takes none",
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

/// Counts a GitHub App manifest's conversion as a check, and against the instance's.
async fn convert(state: &AppState, seat: &Seat) -> Result<(), ApiError> {
    let (user, workspace) = (seat.caller.user.id, seat.workspace.id);
    state
        .checks()?
        .convert(user, workspace)
        .await
        .map_err(|error| {
            if matches!(error, CountError::Full(_)) {
                tracing::info!(%user, %workspace, "refused a GitHub App manifest conversion: too many");
            }
            ApiError::from(error)
        })
}

/// Counts a call to a forge against what the account and the workspace may ask.
async fn count_check(state: &AppState, seat: &Seat) -> Result<(), ApiError> {
    let (user, workspace) = (seat.caller.user.id, seat.workspace.id);
    state
        .checks()?
        .check(user, workspace)
        .await
        .map_err(|error| {
            if matches!(error, CountError::Full(_)) {
                tracing::info!(%user, %workspace, "refused a forge credential check: too many");
            }
            ApiError::from(error)
        })
}

/// The problem for `field` a forge's refusal makes, or the forge's being away.
fn failed(seat: &Seat, field: &'static str, failure: CheckFailure) -> ApiError {
    match failure {
        CheckFailure::Refused(reason) => ApiError::field(field, reason),
        CheckFailure::Unreachable(reason) => {
            tracing::info!(workspace = %seat.workspace.id, reason, "a forge did not answer");
            ApiError::Forge
        }
    }
}

/// What the forge says of `credential`, of the app `app` for a GitHub App's key, or which
/// field to fix.
async fn ask(
    state: &AppState,
    seat: &Seat,
    kind: ConnectionKind,
    url: &str,
    app: Option<u64>,
    credential: &Secret,
) -> Result<CredentialFacts, ApiError> {
    state
        .models()
        .forges
        .check(kind, url, app, credential)
        .await
        .map_err(|failure| failed(seat, "credential", failure))
}

/// A credential to store and what its forge said of it. A GitHub App's private key, which
/// GitHub gives once, is kept whatever GitHub then says of the app.
struct Proven {
    app: Option<u64>,
    credential: Secret,
    facts: CredentialFacts,
    /// The epoch when GitHub did not answer about the app: the next tick asks it again.
    checked_at: jiff::Timestamp,
    unusable_reason: Option<String>,
}

/// The app the manifest flow's `code` created, its private key, and what GitHub says of it.
async fn created_app(
    state: &AppState,
    seat: &Seat,
    url: &str,
    code: &str,
) -> Result<Proven, ApiError> {
    let app = state
        .models()
        .forges
        .create_app(code)
        .await
        .map_err(|failure| failed(seat, "manifestCode", failure))?;
    let checked = state
        .models()
        .forges
        .check(
            ConnectionKind::GithubApp,
            url,
            Some(app.id),
            &app.private_key,
        )
        .await;
    let unchecked = || CredentialFacts {
        account: app.slug.clone(),
        scopes: Vec::new(),
        expires_at: None,
    };
    let now = jiff::Timestamp::now();
    let (facts, checked_at, unusable_reason) = match checked {
        Ok(facts) => (facts, now, None),
        Err(CheckFailure::Refused(reason)) => (unchecked(), now, Some(reason)),
        Err(CheckFailure::Unreachable(reason)) => {
            tracing::info!(workspace = %seat.workspace.id, reason, "GitHub did not answer about a new app");
            (unchecked(), jiff::Timestamp::UNIX_EPOCH, None)
        }
    };
    Ok(Proven {
        app: Some(app.id),
        credential: app.private_key,
        facts: facts.bounded().map_err(|_| ApiError::Forge)?,
        checked_at,
        unusable_reason,
    })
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
    let switchable = switchable(&state, &seat, now).await?;
    Ok(Json(page.answer(connections, |c| {
        ForgeConnectionResponse::new(c, &switchable, now)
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
    let name = request.name.trim();
    let proven = match (kind, request.credential, request.manifest_code) {
        (ConnectionKind::GithubApp, None, Some(code)) => {
            if auth
                .accounts()
                .connections()
                .named(seat.workspace.id, name)
                .await?
            {
                return Err(ApiError::NameTaken);
            }
            convert(&state, &seat).await?;
            created_app(&state, &seat, &url, &code).await?
        }
        (ConnectionKind::GithubApp, _, _) => {
            return Err(ApiError::field(
                "manifestCode",
                "a GitHub App comes from its manifest code alone",
            ));
        }
        (_, Some(credential), None) => {
            let credential = Secret::new(credential.trim());
            count_check(&state, &seat).await?;
            let facts = ask(&state, &seat, kind, &url, None, &credential).await?;
            Proven {
                app: None,
                credential,
                facts,
                checked_at: jiff::Timestamp::now(),
                unusable_reason: None,
            }
        }
        (_, _, _) => {
            return Err(ApiError::field(
                "credential",
                "a token connection needs its token, and no manifest code",
            ));
        }
    };
    let connection = auth
        .accounts()
        .connections()
        .create(
            key,
            seat.workspace.id,
            NewConnection {
                name,
                kind,
                url: &url,
                app: proven.app,
                credential: &proven.credential,
                facts: &proven.facts,
                checked_at: proven.checked_at,
                unusable_reason: proven.unusable_reason.as_deref(),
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
        Json(described(&state, &seat, connection).await?),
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

async fn switchable(
    state: &AppState,
    seat: &Seat,
    now: jiff::Timestamp,
) -> Result<BTreeMap<Uuid, u32>, ApiError> {
    let connections = state.auth()?.accounts().connections();
    Ok(connections.switchable(seat.workspace.id, now).await?)
}

async fn described(
    state: &AppState,
    seat: &Seat,
    connection: Connection,
) -> Result<ForgeConnectionResponse, ApiError> {
    let now = jiff::Timestamp::now();
    let switchable = switchable(state, seat, now).await?;
    Ok(ForgeConnectionResponse::new(connection, &switchable, now))
}

async fn get_connection(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ForgeConnectionPath>,
) -> Result<Json<ForgeConnectionResponse>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    let connection = connection(&state, &seat, path.connection_id).await?;
    Ok(Json(described(&state, &seat, connection).await?))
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
            count_check(&state, &seat).await?;
            Some(
                ask(
                    &state,
                    &seat,
                    current.kind,
                    &current.url,
                    current.app,
                    credential,
                )
                .await?,
            )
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
    Ok(Json(described(&state, &seat, connection).await?))
}

async fn delete_connection(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ForgeConnectionPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let now = auth.accounts().repositories().now().await?;
    let connections = auth.accounts().connections();
    let switches = connections
        .delete(seat.workspace.id, path.connection_id, now)
        .await?;
    for switch in switches {
        tracing::info!(
            workspace = %seat.workspace.id,
            from = %switch.from,
            to = %switch.to,
            repositories = switch.repositories.len(),
            "switched to another forge connection"
        );
    }
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        connection = %path.connection_id,
        "deleted a forge connection"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn list_reachable(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ForgeConnectionPath>,
    Query(query): Query<ReachableRepositoriesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ReachableRepositoryResponse>>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    page.validate()?;
    let candidates = state
        .auth()?
        .accounts()
        .repositories()
        .candidates(
            seat.workspace.id,
            path.connection_id,
            query.q.as_deref().unwrap_or_default(),
            page.window(),
        )
        .await?
        .ok_or_else(|| ApiError::NotFound("forge connection".into()))?;
    Ok(Json(page.answer(candidates, Into::into)))
}

const CHANGE: &str = "`forbidden` for a member or a viewer, `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";
const SAVE: &str = "`invalid`: a field of the wrong shape, a GitLab `url` that is not \
                    `https://` to a host and port the operator allows, a `manifestCode` GitHub \
                    no longer holds, or a `credential` the forge refused or that fournil \
                    cannot use: a GitHub token that is not fine-grained, a GitLab token \
                    without the `api` scope, revoked or no longer active, a GitHub App \
                    lacking a permission Fournil uses. Nothing is saved.";

fn too_many_checks() -> String {
    format!(
        "`too-many-checks`, with `Retry-After` in seconds: the account asked for \
         {CHECKS_PER_ACCOUNT} credential checks in {} minutes, or the workspace's admins for \
         {CHECKS_PER_WORKSPACE}, model providers included.",
        CHECK_WINDOW.as_secs() / 60
    )
}

fn create_docs(op: TransformOperation<'_>) -> TransformOperation<'_> {
    let op = op
        .tag(TAG_FORGE_CONNECTIONS)
        .summary("Create a forge connection")
        .description(
            "Owners and admins. The forge is asked first what the token is: the account it \
             acts as, its scopes and its expiry. A GitHub App's `manifestCode` is turned into \
             the app's private key, and GitHub asked what the app may do. The token or key is \
             encrypted and never returned.",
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
                            "Owners and admins. Its credential goes with it. The repositories \
                             another connection of the workspace reaches switch to it, and the \
                             others are detached. 204 for one gone already.",
                        )
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    CHANGE,
                )
            }),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/forge-connections/{connectionId}/repositories",
            get_with(list_reachable, |op| {
                read(
                    op.tag(TAG_FORGE_CONNECTIONS)
                        .summary("List the repositories a connection reaches")
                        .description(
                            "Owners and admins. By path, as the forge listed them at the \
                             connection's `listedAt`: Fournil lists them again every ten \
                             minutes, and soon after its credential changes.",
                        ),
                )
            }),
        )
}
