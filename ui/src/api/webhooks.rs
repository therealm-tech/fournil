//! The workspace's chat webhooks. A URL grants posting: it goes in and never comes out. It is one
//! of the chat's own, or of a host the operator allows, and takes a first message before anything
//! is saved.

#[cfg(test)]
mod tests;

use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use aide::transform::TransformOperation;
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use domain::secret::Secret;
use domain::webhook::ChatKind;
use notifier_webhook::{Chat as _, Message, chat_url, failure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::credentials::SealingKey;
use store_postgres::limits::CountError;
use store_postgres::webhooks::{MAX_WEBHOOKS, NewWebhook, Webhook, WebhookError, Webhooks};
use store_postgres::workspaces::WorkspaceRole;
use uuid::Uuid;
use validator::Validate;

use super::shared::{Page, PageQuery, Time, body};
use super::workspaces::named;
use super::{SCHEME_SESSION, TAG_WEBHOOKS, from_ui, problem, read};
use crate::access::Seat;
use crate::auth::limiter::{CHECK_WINDOW, CHECKS_PER_ACCOUNT, CHECKS_PER_WORKSPACE};
use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ChatKindResponse {
    Slack,
    Discord,
    /// A Teams Workflows webhook.
    Teams,
}

impl From<ChatKind> for ChatKindResponse {
    fn from(kind: ChatKind) -> Self {
        match kind {
            ChatKind::Slack => Self::Slack,
            ChatKind::Discord => Self::Discord,
            ChatKind::Teams => Self::Teams,
        }
    }
}

impl From<ChatKindResponse> for ChatKind {
    fn from(kind: ChatKindResponse) -> Self {
        match kind {
            ChatKindResponse::Slack => Self::Slack,
            ChatKindResponse::Discord => Self::Discord,
            ChatKindResponse::Teams => Self::Teams,
        }
    }
}

/// A webhook, never with its URL.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebhookResponse {
    pub id: String,
    pub name: String,
    pub kind: ChatKindResponse,
    /// Why the last message did not go through; `null` when it did.
    pub failure: Option<String>,
    /// Absent once that account is gone.
    pub creator_id: Option<String>,
    pub created_at: Time,
    pub updated_at: Time,
}

impl From<Webhook> for WebhookResponse {
    fn from(webhook: Webhook) -> Self {
        Self {
            id: webhook.id.to_string(),
            name: webhook.name,
            kind: webhook.kind.into(),
            failure: webhook.failure,
            creator_id: webhook.created_by.map(|id| id.to_string()),
            created_at: Time(webhook.created_at),
            updated_at: Time(webhook.updated_at),
        }
    }
}

#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateWebhookRequest {
    /// Unique in the workspace.
    #[validate(length(max = 80), custom(function = named))]
    pub name: String,
    pub kind: ChatKindResponse,
    /// The address the chat gave: `https://` to that chat, or to a host the operator allows.
    /// Never returned.
    #[validate(length(min = 1, max = 2000, message = "between 1 and 2000 characters"))]
    pub url: String,
}

impl std::fmt::Debug for CreateWebhookRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateWebhookRequest")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// What changes; a field left out keeps its value. Its kind never changes.
#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateWebhookRequest {
    #[validate(length(max = 80), custom(function = named))]
    pub name: Option<String>,
    /// Replaces the stored URL; left out, the stored one stays.
    #[validate(length(min = 1, max = 2000, message = "between 1 and 2000 characters"))]
    pub url: Option<String>,
}

impl std::fmt::Debug for UpdateWebhookRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateWebhookRequest")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebhookPath {
    pub webhook_id: Uuid,
}

impl From<WebhookError> for ApiError {
    fn from(error: WebhookError) -> Self {
        match error {
            WebhookError::NameTaken => Self::NameTaken,
            WebhookError::TooMany => Self::field("name", error.to_string()),
            WebhookError::Credential(error) => {
                tracing::warn!(%error, "cannot seal a webhook's URL");
                Self::Unavailable
            }
            WebhookError::Store(error) => error.into(),
        }
    }
}

fn key(state: &AppState) -> Result<&SealingKey, ApiError> {
    state
        .models()
        .key
        .as_ref()
        .ok_or(ApiError::NoCredentialsKey)
}

fn webhooks(state: &AppState) -> Result<Webhooks, ApiError> {
    Ok(state.auth()?.accounts().webhooks())
}

/// `value` once it took a first message, as often as the account and the workspace may ask.
async fn proven(
    state: &AppState,
    seat: &Seat,
    kind: ChatKind,
    value: &str,
) -> Result<Secret, ApiError> {
    let url = chat_url(kind, value, &state.config().allowed_hosts)
        .map_err(|error| ApiError::field("url", error.to_string()))?;
    let (user, workspace) = (seat.caller.user.id, seat.workspace.id);
    state
        .checks()?
        .check(user, workspace)
        .await
        .map_err(|error| {
            if matches!(error, CountError::Full(_)) {
                tracing::info!(%user, %workspace, "refused to try a webhook: too many checks");
            }
            ApiError::from(error)
        })?;
    let hello = Message::hello(&seat.workspace.name);
    let posted = state.models().chat.post(kind, &url, &hello).await;
    posted.map_err(|error| {
        tracing::info!(%user, %workspace, ?kind, %error, "a new webhook did not take a message");
        ApiError::field("url", failure(&error))
    })?;
    Ok(url)
}

/// Refuses before anything is posted what the database would refuse after.
fn free(existing: &[Webhook], name: &str, but: Option<Uuid>) -> Result<(), WebhookError> {
    if existing
        .iter()
        .any(|webhook| webhook.name == name && Some(webhook.id) != but)
    {
        return Err(WebhookError::NameTaken);
    }
    if but.is_none() && existing.len() >= MAX_WEBHOOKS {
        return Err(WebhookError::TooMany);
    }
    Ok(())
}

async fn list_webhooks(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<WebhookResponse>>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    page.validate()?;
    let all = webhooks(&state)?.list(seat.workspace.id).await?;
    Ok(Json(page.page(all, WebhookResponse::from)))
}

async fn create_webhook(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<CreateWebhookRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<WebhookResponse>), ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    from_ui(&state, &headers)?;
    let key = key(&state)?;
    let request = body(request)?;
    let (name, kind) = (request.name.trim(), ChatKind::from(request.kind));
    let webhooks = webhooks(&state)?;
    free(&webhooks.list(seat.workspace.id).await?, name, None)?;
    let url = proven(&state, &seat, kind, &request.url).await?;
    let new = NewWebhook {
        name,
        kind,
        url: &url,
        created_by: seat.caller.user.id,
    };
    let webhook = webhooks.create(key, seat.workspace.id, new).await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        webhook = %webhook.id,
        ?kind,
        "created a webhook"
    );
    Ok((StatusCode::CREATED, Json(webhook.into())))
}

async fn get_webhook(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<WebhookPath>,
) -> Result<Json<WebhookResponse>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    let webhook = webhooks(&state)?
        .webhook(seat.workspace.id, path.webhook_id)
        .await?;
    webhook
        .map(|webhook| Json(webhook.into()))
        .ok_or_else(not_found)
}

fn not_found() -> ApiError {
    ApiError::NotFound("webhook".into())
}

async fn update_webhook(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<WebhookPath>,
    headers: HeaderMap,
    request: Result<Json<UpdateWebhookRequest>, JsonRejection>,
) -> Result<Json<WebhookResponse>, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    from_ui(&state, &headers)?;
    let key = key(&state)?;
    let request = body(request)?;
    let webhooks = webhooks(&state)?;
    let existing = webhooks.list(seat.workspace.id).await?;
    let current = existing
        .iter()
        .find(|webhook| webhook.id == path.webhook_id)
        .ok_or_else(not_found)?;
    let name = request.name.as_deref().map(str::trim);
    if let Some(name) = name {
        free(&existing, name, Some(current.id))?;
    }
    let url = match &request.url {
        Some(value) => Some(proven(&state, &seat, current.kind, value).await?),
        None => None,
    };
    let webhook = webhooks
        .update(key, seat.workspace.id, current.id, name, url.as_ref())
        .await?
        .ok_or_else(not_found)?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        webhook = %webhook.id,
        url_replaced = url.is_some(),
        "changed a webhook"
    );
    Ok(Json(webhook.into()))
}

async fn delete_webhook(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<WebhookPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    from_ui(&state, &headers)?;
    webhooks(&state)?
        .delete(seat.workspace.id, path.webhook_id)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        webhook = %path.webhook_id,
        "deleted a webhook"
    );
    Ok(StatusCode::NO_CONTENT)
}

const CHANGE: &str = "`forbidden` for a member or a viewer, `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";
const CONFLICT: &str = "`no-credentials-key`: the operator has set no \
                        `model_providers.public_key_file`. `name-taken`: another webhook has this \
                        name.";

fn saving(op: TransformOperation<'_>) -> TransformOperation<'_> {
    let op = op.tag(TAG_WEBHOOKS).security_requirement(SCHEME_SESSION);
    let op = problem::<403>(op, CHANGE);
    let op = problem::<409>(op, CONFLICT);
    let op = problem::<422>(
        op,
        &format!(
            "`invalid`: a field of the wrong shape, an 11th webhook (`name`: {MAX_WEBHOOKS} at \
             most), or a URL (`url`) that is no address of the chat, nor of a host the operator \
             allows, or that did not take the first message. Nothing is saved."
        ),
    );
    problem::<429>(
        op,
        &format!(
            "`too-many-checks`, with `Retry-After` in seconds: the account asked for \
             {CHECKS_PER_ACCOUNT} checks in {} minutes, or the workspace's admins for \
             {CHECKS_PER_WORKSPACE}, those of model providers and forge connections included.",
            CHECK_WINDOW.as_secs() / 60
        ),
    )
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/webhooks",
            get_with(list_webhooks, |op| {
                read(
                    op.tag(TAG_WEBHOOKS)
                        .summary("List the webhooks")
                        .description("Owners and admins. By name. Never with a URL."),
                )
            })
            .post_with(create_webhook, |op| {
                saving(op)
                    .summary("Create a webhook")
                    .description(
                        "Owners and admins. Fournil posts a first message to the URL, then \
                         encrypts it; it is never returned.",
                    )
                    .response::<201, Json<WebhookResponse>>()
            }),
        )
        .api_route(
            "/webhooks/{webhookId}",
            get_with(get_webhook, |op| {
                read(
                    op.tag(TAG_WEBHOOKS)
                        .summary("Read a webhook")
                        .description("Owners and admins. Never with its URL."),
                )
            })
            .patch_with(update_webhook, |op| {
                saving(op).summary("Change a webhook").description(
                    "Owners and admins. A field left out keeps its value. A new URL takes a first \
                     message before it replaces the stored one.",
                )
            })
            .delete_with(delete_webhook, |op| {
                problem::<403>(
                    op.tag(TAG_WEBHOOKS)
                        .summary("Delete a webhook")
                        .description(
                            "Owners and admins. Its URL goes with it. 204 for one gone already.",
                        )
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    CHANGE,
                )
            }),
        )
}
