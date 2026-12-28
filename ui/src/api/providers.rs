//! The workspace's model providers. A credential goes in and never comes out: the answers say
//! whether one is stored, and a change without one keeps it. A stored key only ever goes to
//! the base URL it came with: a new base URL takes the key again. Each new credential or base
//! URL is proven by one free call listing the provider's models before anything is saved.

#[cfg(test)]
pub(crate) mod tests;

use std::collections::BTreeSet;

use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use aide::transform::TransformOperation;
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use domain::secret::Secret;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::credentials::{CredentialError, SealingKey};
use store_postgres::limits::CountError;
use store_postgres::providers::{
    DeclaredModel, NewProvider, Provider, ProviderChange, ProviderError, ProviderKind,
};
use store_postgres::workspaces::WorkspaceRole;
use uuid::Uuid;
use validator::Validate;

use super::profiles::{Offer, all_profiles, catalogue};
use super::shared::{Page, PageQuery, Time, body};
use super::workspaces::named;
use super::{SCHEME_SESSION, TAG_MODEL_PROVIDERS, from_ui, problem, read};
use crate::access::Seat;
use crate::auth::limiter::{CHECK_WINDOW, CHECKS_PER_ACCOUNT, CHECKS_PER_WORKSPACE};
use crate::error::ApiError;
use crate::models::{CatalogueModel, CheckFailure, Probe, ProviderCheck as _, base_url};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ModelProviderKindResponse {
    /// An Anthropic API key, offering pi's Anthropic models.
    AnthropicApiKey,
    /// A Claude subscription's OAuth token, as `claude setup-token` makes, offering pi's
    /// Anthropic models.
    ClaudeSubscription,
    /// An endpoint speaking the API of `OpenAI`, offering the models declared on it.
    OpenaiCompatible,
}

impl From<ProviderKind> for ModelProviderKindResponse {
    fn from(kind: ProviderKind) -> Self {
        match kind {
            ProviderKind::AnthropicApiKey => Self::AnthropicApiKey,
            ProviderKind::ClaudeSubscription => Self::ClaudeSubscription,
            ProviderKind::OpenaiCompatible => Self::OpenaiCompatible,
        }
    }
}

impl From<ModelProviderKindResponse> for ProviderKind {
    fn from(kind: ModelProviderKindResponse) -> Self {
        match kind {
            ModelProviderKindResponse::AnthropicApiKey => Self::AnthropicApiKey,
            ModelProviderKindResponse::ClaudeSubscription => Self::ClaudeSubscription,
            ModelProviderKindResponse::OpenaiCompatible => Self::OpenaiCompatible,
        }
    }
}

/// A model and its prices in US dollars per million tokens; `null` for a price nobody gave.
/// A budget takes only a model with both.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelResponse {
    pub id: String,
    pub input_usd_per_mtok: Option<f64>,
    pub output_usd_per_mtok: Option<f64>,
}

impl From<CatalogueModel> for ModelResponse {
    fn from(model: CatalogueModel) -> Self {
        Self {
            id: model.id,
            input_usd_per_mtok: model.input_usd_per_mtok,
            output_usd_per_mtok: model.output_usd_per_mtok,
        }
    }
}

/// A provider, never with its credential.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderResponse {
    pub id: String,
    pub name: String,
    pub kind: ModelProviderKindResponse,
    /// An OpenAI-compatible provider's only.
    pub base_url: Option<String>,
    /// Whether a credential is stored. It is never shown again.
    pub credential_stored: bool,
    /// The models an OpenAI-compatible provider declares; empty for the others, whose models
    /// are at `/models`.
    pub models: Vec<ModelResponse>,
    /// Absent once that account is gone.
    pub creator_id: Option<String>,
    pub created_at: Time,
    pub updated_at: Time,
}

impl From<Provider> for ModelProviderResponse {
    fn from(provider: Provider) -> Self {
        Self {
            id: provider.id.to_string(),
            name: provider.name,
            kind: provider.kind.into(),
            base_url: provider.base_url,
            credential_stored: provider.has_credential,
            models: provider
                .models
                .into_iter()
                .map(|m| ModelResponse {
                    id: m.model,
                    input_usd_per_mtok: m.input_usd_per_mtok,
                    output_usd_per_mtok: m.output_usd_per_mtok,
                })
                .collect(),
            creator_id: provider.created_by.map(|id| id.to_string()),
            created_at: Time(provider.created_at),
            updated_at: Time(provider.updated_at),
        }
    }
}

/// A model an OpenAI-compatible provider serves, with its prices when known.
#[derive(Debug, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclaredModelRequest {
    /// As the endpoint names it.
    #[validate(length(min = 1, max = 200))]
    pub id: String,
    /// US dollars per million input tokens.
    #[validate(range(min = 0.0))]
    pub input_usd_per_mtok: Option<f64>,
    /// US dollars per million output tokens.
    #[validate(range(min = 0.0))]
    pub output_usd_per_mtok: Option<f64>,
}

impl From<DeclaredModelRequest> for DeclaredModel {
    fn from(request: DeclaredModelRequest) -> Self {
        Self {
            model: request.id,
            input_usd_per_mtok: request.input_usd_per_mtok,
            output_usd_per_mtok: request.output_usd_per_mtok,
        }
    }
}

#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateModelProviderRequest {
    /// Unique in the workspace.
    #[validate(length(max = 80), custom(function = named))]
    pub name: String,
    pub kind: ModelProviderKindResponse,
    /// An OpenAI-compatible provider's, which it needs: `https://` to a host the operator
    /// allows, its `/models` listing the models.
    #[validate(length(max = 2000))]
    pub base_url: Option<String>,
    /// An API key or a subscription token; optional for an OpenAI-compatible provider. Never
    /// returned.
    #[validate(length(min = 1, max = 4096, message = "between 1 and 4096 characters"))]
    pub credential: Option<String>,
    /// An OpenAI-compatible provider's, which declares one at least.
    #[serde(default)]
    #[validate(length(max = 100), nested)]
    pub models: Vec<DeclaredModelRequest>,
}

impl std::fmt::Debug for CreateModelProviderRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateModelProviderRequest")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// What changes; a field left out keeps its value. Its kind never changes.
#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateModelProviderRequest {
    #[validate(length(max = 80), custom(function = named))]
    pub name: Option<String>,
    #[validate(length(max = 2000))]
    pub base_url: Option<String>,
    /// Replaces the stored credential; left out, the stored one stays.
    #[validate(length(min = 1, max = 4096, message = "between 1 and 4096 characters"))]
    pub credential: Option<String>,
    /// Replaces every declared model.
    #[validate(length(max = 100), nested)]
    pub models: Option<Vec<DeclaredModelRequest>>,
}

impl std::fmt::Debug for UpdateModelProviderRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateModelProviderRequest")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderPath {
    pub provider_id: Uuid,
}

fn key(state: &AppState) -> Result<&SealingKey, ApiError> {
    state
        .models()
        .key
        .as_ref()
        .ok_or(ApiError::NoCredentialsKey)
}

/// The declared models, refused when there are none or one is declared twice.
fn declared(models: Vec<DeclaredModelRequest>) -> Result<Vec<DeclaredModel>, ApiError> {
    if models.is_empty() {
        return Err(ApiError::field("models", "declare one model at least"));
    }
    let mut seen = BTreeSet::new();
    if let Some(twice) = models.iter().find(|m| !seen.insert(m.id.as_str())) {
        return Err(ApiError::field(
            "models",
            format!("`{}` is declared twice", twice.id),
        ));
    }
    Ok(models.into_iter().map(DeclaredModel::from).collect())
}

fn parsed_base_url(state: &AppState, value: &str) -> Result<url::Url, ApiError> {
    base_url(value, &state.config().allowed_hosts)
        .map_err(|error| ApiError::field("baseUrl", error.to_string()))
}

/// Proves the provider works, or says which field to fix, as often as the account and the
/// workspace may.
async fn prove(
    state: &AppState,
    seat: &Seat,
    kind: ProviderKind,
    probe: Probe,
) -> Result<(), ApiError> {
    let (user, workspace) = (seat.caller.user.id, seat.workspace.id);
    state
        .checks()?
        .check(user, workspace)
        .await
        .map_err(|error| {
            if matches!(error, CountError::Full(_)) {
                tracing::info!(%user, %workspace, "refused a model provider check: too many");
            }
            ApiError::from(error)
        })?;
    match state.models().checker.check(probe).await {
        Ok(()) => Ok(()),
        Err(CheckFailure::Refused) => Err(ApiError::field(
            "credential",
            "the provider refused this credential",
        )),
        Err(failure) if kind == ProviderKind::OpenaiCompatible => Err(ApiError::field(
            "baseUrl",
            format!("no model list there: {failure}"),
        )),
        Err(_) => Err(ApiError::ProviderUnavailable),
    }
}

fn probe(
    kind: ProviderKind,
    base_url: Option<url::Url>,
    credential: Option<Secret>,
) -> Option<Probe> {
    match (kind, base_url, credential) {
        (ProviderKind::AnthropicApiKey, _, Some(key)) => Some(Probe::AnthropicApiKey(key)),
        (ProviderKind::ClaudeSubscription, _, Some(token)) => {
            Some(Probe::ClaudeSubscription(token))
        }
        (ProviderKind::OpenaiCompatible, Some(base_url), key) => {
            Some(Probe::OpenaiCompatible { base_url, key })
        }
        _ => None,
    }
}

impl From<ProviderError> for ApiError {
    fn from(error: ProviderError) -> Self {
        match error {
            ProviderError::NameTaken => Self::NameTaken,
            ProviderError::InUse => Self::ProviderInUse(Vec::new()),
            ProviderError::Credential(CredentialError::Open) => Self::CredentialUnreadable,
            ProviderError::Credential(error) => {
                tracing::warn!(%error, "cannot seal a model credential");
                Self::Unavailable
            }
            ProviderError::Store(error) => error.into(),
        }
    }
}

async fn list_providers(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ModelProviderResponse>>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    page.validate()?;
    let providers = state
        .auth()?
        .accounts()
        .providers()
        .providers(seat.workspace.id, page.window())
        .await?;
    Ok(Json(page.answer(providers, ModelProviderResponse::from)))
}

async fn create_provider(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<CreateModelProviderRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ModelProviderResponse>), ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let key = key(&state)?;
    let request = body(request)?;
    let kind = ProviderKind::from(request.kind);
    let credential = request.credential.map(Secret::new);
    let (base_url, models) = if kind == ProviderKind::OpenaiCompatible {
        let value = request
            .base_url
            .ok_or_else(|| ApiError::field("baseUrl", "an OpenAI-compatible provider needs one"))?;
        (
            Some(parsed_base_url(&state, &value)?),
            declared(request.models)?,
        )
    } else {
        if request.base_url.is_some() {
            return Err(ApiError::field(
                "baseUrl",
                "only an OpenAI-compatible provider has one",
            ));
        }
        if !request.models.is_empty() {
            return Err(ApiError::field(
                "models",
                "only an OpenAI-compatible provider declares models",
            ));
        }
        (None, Vec::new())
    };
    let probe = probe(kind, base_url.clone(), credential.clone())
        .ok_or_else(|| ApiError::field("credential", "this kind of provider needs one"))?;
    prove(&state, &seat, kind, probe).await?;
    let provider = auth
        .accounts()
        .providers()
        .create(
            key,
            seat.workspace.id,
            NewProvider {
                name: request.name.trim(),
                kind,
                base_url: base_url.as_ref().map(url::Url::as_str),
                credential: credential.as_ref(),
                models: &models,
                created_by: seat.caller.user.id,
            },
        )
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        provider = %provider.id,
        kind = kind.as_str(),
        "created a model provider"
    );
    Ok((StatusCode::CREATED, Json(provider.into())))
}

async fn provider(state: &AppState, seat: &Seat, id: Uuid) -> Result<Provider, ApiError> {
    state
        .auth()?
        .accounts()
        .providers()
        .provider(seat.workspace.id, id)
        .await?
        .ok_or_else(|| ApiError::NotFound("provider".into()))
}

async fn get_provider(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ModelProviderPath>,
) -> Result<Json<ModelProviderResponse>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    Ok(Json(
        provider(&state, &seat, path.provider_id).await?.into(),
    ))
}

/// The defaults and profiles that `change` would leave on a model the provider no longer
/// offers, or on one with no price under a budget.
async fn broken_by(
    state: &AppState,
    seat: &Seat,
    changed: Provider,
) -> Result<Vec<String>, ApiError> {
    let offer = Offer::load(state, seat.workspace.id)
        .await?
        .with(changed, &state.models().anthropic);
    let profiles = state.auth()?.accounts().profiles();
    let defaults = profiles.defaults(seat.workspace.id).await?;
    let all = all_profiles(state, seat.workspace.id).await?;
    Ok(offer.breaks(defaults.as_ref(), &all))
}

async fn update_provider(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ModelProviderPath>,
    headers: HeaderMap,
    request: Result<Json<UpdateModelProviderRequest>, JsonRejection>,
) -> Result<Json<ModelProviderResponse>, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let key = key(&state)?;
    let request = body(request)?;
    let current = provider(&state, &seat, path.provider_id).await?;
    let openai = current.kind == ProviderKind::OpenaiCompatible;
    if !openai && request.base_url.is_some() {
        return Err(ApiError::field(
            "baseUrl",
            "only an OpenAI-compatible provider has one",
        ));
    }
    if !openai && request.models.is_some() {
        return Err(ApiError::field(
            "models",
            "only an OpenAI-compatible provider declares models",
        ));
    }
    let base_url = request
        .base_url
        .as_deref()
        .map(|value| parsed_base_url(&state, value))
        .transpose()?
        .filter(|url| current.base_url.as_deref() != Some(url.as_str()));
    let models = request.models.map(declared).transpose()?;
    let credential = request.credential.map(Secret::new);
    if base_url.is_some() && credential.is_none() && current.has_credential {
        return Err(ApiError::field(
            "credential",
            "send the key again with a new base URL",
        ));
    }
    if credential.is_some() || base_url.is_some() {
        let base = match &base_url {
            Some(url) => Some(url.clone()),
            None => current
                .base_url
                .as_deref()
                .map(|value| parsed_base_url(&state, value))
                .transpose()?,
        };
        let probe = probe(current.kind, base, credential.clone())
            .ok_or_else(|| ApiError::field("credential", "this kind of provider needs one"))?;
        prove(&state, &seat, current.kind, probe).await?;
    }
    if let Some(models) = &models {
        let changed = Provider {
            models: models.clone(),
            ..current.clone()
        };
        let broken = broken_by(&state, &seat, changed).await?;
        if !broken.is_empty() {
            return Err(ApiError::ProviderInUse(broken));
        }
    }
    let provider = auth
        .accounts()
        .providers()
        .update(
            key,
            seat.workspace.id,
            current.id,
            ProviderChange {
                name: request.name.as_deref().map(str::trim),
                base_url: base_url.as_ref().map(url::Url::as_str),
                credential: credential.as_ref(),
                models: models.as_deref(),
            },
        )
        .await?
        .ok_or_else(|| ApiError::NotFound("provider".into()))?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        provider = %provider.id,
        credential_replaced = credential.is_some(),
        "changed a model provider"
    );
    Ok(Json(provider.into()))
}

async fn delete_provider(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ModelProviderPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let profiles = auth.accounts().profiles();
    let references = |p: &store_postgres::profiles::Profile| {
        p.settings
            .models
            .values()
            .any(|c| c.provider_id == path.provider_id)
    };
    let mut holders = Vec::new();
    if profiles
        .defaults(seat.workspace.id)
        .await?
        .is_some_and(|d| references(&d))
    {
        holders.push("defaults".to_owned());
    }
    holders.extend(
        all_profiles(&state, seat.workspace.id)
            .await?
            .into_iter()
            .filter(|p| references(p))
            .filter_map(|p| p.name),
    );
    if !holders.is_empty() {
        return Err(ApiError::ProviderInUse(holders));
    }
    auth.accounts()
        .providers()
        .delete(seat.workspace.id, path.provider_id)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        provider = %path.provider_id,
        "deleted a model provider"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn list_models(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ModelProviderPath>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ModelResponse>>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    page.validate()?;
    let provider = provider(&state, &seat, path.provider_id).await?;
    let models = catalogue(&provider, &state.models().anthropic);
    Ok(Json(page.page(models, ModelResponse::from)))
}

const CHANGE: &str = "`forbidden` for a member or a viewer, `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";
const SAVE: &str = "`invalid`: a field of the wrong shape, or the provider refused the \
                    credential (`credential`) or listed no models at the base URL (`baseUrl`). \
                    A base URL must be `https://` to a host and port the operator allows. \
                    Nothing is saved.";

fn too_many_checks() -> String {
    format!(
        "`too-many-checks`, with `Retry-After` in seconds: the account asked for \
         {CHECKS_PER_ACCOUNT} checks in {} minutes, or the workspace's admins for \
         {CHECKS_PER_WORKSPACE}.",
        CHECK_WINDOW.as_secs() / 60
    )
}

fn create_docs(op: TransformOperation<'_>) -> TransformOperation<'_> {
    let op = op
        .tag(TAG_MODEL_PROVIDERS)
        .summary("Create a model provider")
        .description(
            "Owners and admins. One free call listing its models proves the credential, or the \
             base URL, first. The credential is encrypted and never returned.",
        )
        .security_requirement(SCHEME_SESSION)
        .response::<201, Json<ModelProviderResponse>>();
    let op = problem::<403>(op, CHANGE);
    let op = problem::<422>(op, SAVE);
    let op = problem::<409>(
        op,
        "`no-credentials-key`: the operator has set no `model_providers.public_key_file`. \
         `name-taken`: another provider has this name.",
    );
    let op = problem::<502>(
        op,
        "`provider-unavailable`: the Anthropic API did not answer.",
    );
    problem::<429>(op, &too_many_checks())
}

fn update_docs(op: TransformOperation<'_>) -> TransformOperation<'_> {
    let op = op
        .tag(TAG_MODEL_PROVIDERS)
        .summary("Change a model provider")
        .description(
            "Owners and admins. A field left out keeps its value: without `credential`, the \
             stored credential stays, since it is never shown. A new `baseUrl` takes \
             `credential` too when one is stored, since a stored key goes nowhere but where it \
             came with. A new credential or base URL is proven first. `models` replaces every \
             declared model.",
        )
        .security_requirement(SCHEME_SESSION);
    let op = problem::<403>(op, CHANGE);
    let op = problem::<422>(op, SAVE);
    let op = problem::<409>(
        op,
        "`no-credentials-key`, `name-taken`; `provider-in-use`: the defaults or a profile use a \
         model the change removes or leaves without a price, which `detail` names.",
    );
    let op = problem::<502>(
        op,
        "`provider-unavailable`: the Anthropic API did not answer.",
    );
    problem::<429>(op, &too_many_checks())
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/workspaces/{workspaceSlug}/model-providers",
            get_with(list_providers, |op| {
                read(
                    op.tag(TAG_MODEL_PROVIDERS)
                        .summary("List the model providers")
                        .description("Owners and admins. By name. Never with a credential."),
                )
            })
            .post_with(create_provider, create_docs),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/model-providers/{providerId}",
            get_with(get_provider, |op| {
                read(
                    op.tag(TAG_MODEL_PROVIDERS)
                        .summary("Read a model provider")
                        .description("Owners and admins. Never with its credential."),
                )
            })
            .patch_with(update_provider, update_docs)
            .delete_with(delete_provider, |op| {
                problem::<409>(
                    problem::<403>(
                        op.tag(TAG_MODEL_PROVIDERS)
                            .summary("Delete a model provider")
                            .description(
                                "Owners and admins. Its credential goes with it. 204 for one \
                                 gone already.",
                            )
                            .security_requirement(SCHEME_SESSION)
                            .response::<204, ()>(),
                        CHANGE,
                    ),
                    "`provider-in-use`: the defaults or a profile use it; `detail` names them.",
                )
            }),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/model-providers/{providerId}/models",
            get_with(list_models, |op| {
                read(
                    op.tag(TAG_MODEL_PROVIDERS)
                        .summary("List a provider's models")
                        .description(
                            "Owners and admins. pi's list of Anthropic models for an Anthropic \
                             key or a Claude subscription, the declared models for an \
                             OpenAI-compatible provider, with their prices.",
                        ),
                )
            }),
        )
}
