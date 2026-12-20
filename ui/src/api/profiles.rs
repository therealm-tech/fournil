//! The workspace's defaults, its profiles, and the rules both follow: every model is one its
//! provider offers, and a dollar budget covers only models with a price, its own or those it
//! follows.

#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU32;

use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use domain::budget::{Amount, Tokens, Unit};
use domain::run::Usd;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Number;
use store_postgres::accounts::Window;
use store_postgres::profiles::{Budget, ModelChoice, ModelRole, Profile, ProfileSettings};
use store_postgres::providers::{Provider, ProviderKind};
use store_postgres::workspaces::WorkspaceRole;
use uuid::Uuid;
use validator::{Validate, ValidationError};

use super::shared::{Page, PageQuery, Time, body};
use super::{SCHEME_SESSION, TAG_PROFILES, from_ui, problem, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::models::CatalogueModel;
use crate::state::AppState;

/// What every collection the rules read at once holds at most.
const EVERYTHING: Window = Window {
    limit: i64::MAX,
    offset: 0,
};

/// The roles a profile may set: every one but the releaser.
const PROFILE_ROLES: [ModelRole; 3] =
    [ModelRole::SpecCheck, ModelRole::Author, ModelRole::Reviewer];

fn role_name(role: ModelRole) -> &'static str {
    match role {
        ModelRole::SpecCheck => "spec check",
        ModelRole::Author => "author",
        ModelRole::Reviewer => "reviewer",
        ModelRole::Releaser => "releaser",
    }
}

/// The models of a provider: pi's Anthropic list for an Anthropic kind, what an
/// OpenAI-compatible one declares.
pub(super) fn catalogue(provider: &Provider, anthropic: &[CatalogueModel]) -> Vec<CatalogueModel> {
    match provider.kind {
        ProviderKind::AnthropicApiKey | ProviderKind::ClaudeSubscription => anthropic.to_vec(),
        ProviderKind::OpenaiCompatible => provider
            .models
            .iter()
            .map(|m| CatalogueModel {
                id: m.model.clone(),
                input_usd_per_mtok: m.input_usd_per_mtok,
                output_usd_per_mtok: m.output_usd_per_mtok,
            })
            .collect(),
    }
}

/// The workspace's providers, and what each offers.
pub(super) struct Offer {
    providers: HashMap<Uuid, (Provider, Vec<CatalogueModel>)>,
}

impl Offer {
    pub(super) async fn load(state: &AppState, workspace: Uuid) -> Result<Self, ApiError> {
        let providers = state
            .auth()?
            .accounts()
            .providers()
            .providers(workspace, EVERYTHING)
            .await?;
        let anthropic = &state.models().anthropic;
        Ok(Self {
            providers: providers
                .items
                .into_iter()
                .map(|p| {
                    let models = catalogue(&p, anthropic);
                    (p.id, (p, models))
                })
                .collect(),
        })
    }

    /// The offer with `provider` as a change would leave it.
    pub(super) fn with(mut self, provider: Provider, anthropic: &[CatalogueModel]) -> Self {
        let models = catalogue(&provider, anthropic);
        self.providers.insert(provider.id, (provider, models));
        self
    }

    fn provider_name(&self, id: Uuid) -> Option<&str> {
        self.providers.get(&id).map(|(p, _)| p.name.as_str())
    }

    fn model(&self, choice: &ModelChoice) -> Option<&CatalogueModel> {
        self.providers
            .get(&choice.provider_id)?
            .1
            .iter()
            .find(|m| m.id == choice.model)
    }

    /// Why `settings` cannot stand, as the field and the message of a 422. A profile names
    /// the `defaults` it follows for the roles it leaves empty.
    fn check(
        &self,
        settings: &ProfileSettings,
        defaults: Option<&ProfileSettings>,
    ) -> Result<(), (&'static str, String)> {
        for (role, choice) in &settings.models {
            if self.model(choice).is_none() {
                return Err((
                    "models",
                    format!(
                        "{}: `{}` is not a model of this provider",
                        role_name(*role),
                        choice.model
                    ),
                ));
            }
        }
        if settings.budget.unit != Unit::Usd {
            return Ok(());
        }
        let roles: &[ModelRole] = if defaults.is_some() {
            &PROFILE_ROLES
        } else {
            &ModelRole::ALL
        };
        for role in roles {
            let choice = settings
                .models
                .get(role)
                .or_else(|| defaults.and_then(|d| d.models.get(role)));
            if let Some(choice) = choice
                && self.model(choice).is_some_and(|m| !m.priced())
            {
                return Err((
                    "budget",
                    format!(
                        "counts dollars, and the {} model `{}` has no price: count it in tokens",
                        role_name(*role),
                        choice.model
                    ),
                ));
            }
        }
        Ok(())
    }

    /// The models without a price that `settings` runs with, its own or those it follows in
    /// `defaults`, each once.
    fn unpriced(
        &self,
        settings: &ProfileSettings,
        defaults: Option<&ProfileSettings>,
    ) -> Vec<UnpricedModelResponse> {
        let roles: &[ModelRole] = if defaults.is_some() {
            &PROFILE_ROLES
        } else {
            &ModelRole::ALL
        };
        let mut unpriced: Vec<UnpricedModelResponse> = Vec::new();
        for role in roles {
            let choice = settings
                .models
                .get(role)
                .or_else(|| defaults.and_then(|d| d.models.get(role)));
            if let Some(choice) = choice
                && self.model(choice).is_some_and(|m| !m.priced())
            {
                let model = UnpricedModelResponse {
                    provider_name: self.provider_name(choice.provider_id).map(str::to_owned),
                    model: choice.model.clone(),
                };
                if !unpriced.contains(&model) {
                    unpriced.push(model);
                }
            }
        }
        unpriced
    }

    /// The names of what this offer breaks: `defaults` when they break, then each profile
    /// that breaks when following `defaults`.
    pub(super) fn breaks(&self, defaults: Option<&Profile>, profiles: &[Profile]) -> Vec<String> {
        let mut broken = Vec::new();
        if let Some(defaults) = defaults
            && self.check(&defaults.settings, None).is_err()
        {
            broken.push("defaults".to_owned());
        }
        let followed = defaults.map(|d| &d.settings);
        for profile in profiles {
            let empty = ProfileSettings {
                models: BTreeMap::new(),
                ..profile.settings.clone()
            };
            if self
                .check(&profile.settings, followed.or(Some(&empty)))
                .is_err()
            {
                broken.extend(profile.name.clone());
            }
        }
        broken
    }
}

/// The profiles of the workspace, every one of them.
pub(super) async fn all_profiles(
    state: &AppState,
    workspace: Uuid,
) -> Result<Vec<Profile>, ApiError> {
    Ok(state
        .auth()?
        .accounts()
        .profiles()
        .profiles(workspace, EVERYTHING)
        .await?
        .items)
}

/// What a budget counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BudgetUnitResponse {
    Usd,
    Tokens,
}

impl From<Unit> for BudgetUnitResponse {
    fn from(unit: Unit) -> Self {
        match unit {
            Unit::Usd => Self::Usd,
            Unit::Tokens => Self::Tokens,
        }
    }
}

impl From<BudgetUnitResponse> for Unit {
    fn from(unit: BudgetUnitResponse) -> Self {
        match unit {
            BudgetUnitResponse::Usd => Self::Usd,
            BudgetUnitResponse::Tokens => Self::Tokens,
        }
    }
}

/// A model of one of the workspace's providers.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelChoiceRequest {
    pub provider_id: Uuid,
    #[validate(length(min = 1, max = 200))]
    pub model: String,
}

impl From<ModelChoiceRequest> for ModelChoice {
    fn from(request: ModelChoiceRequest) -> Self {
        Self {
            provider_id: request.provider_id,
            model: request.model,
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelChoiceResponse {
    pub provider_id: String,
    /// Absent for a provider the caller cannot see.
    pub provider_name: Option<String>,
    pub model: String,
}

/// The default model of each role, every one of them set.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefaultModelsRequest {
    #[validate(nested)]
    pub spec_check: ModelChoiceRequest,
    #[validate(nested)]
    pub author: ModelChoiceRequest,
    #[validate(nested)]
    pub reviewer: ModelChoiceRequest,
    #[validate(nested)]
    pub releaser: ModelChoiceRequest,
}

/// The models a profile sets: a role left out follows the defaults. The releaser always
/// takes its default model.
#[derive(Debug, Default, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfileModelsRequest {
    #[validate(nested)]
    pub spec_check: Option<ModelChoiceRequest>,
    #[validate(nested)]
    pub author: Option<ModelChoiceRequest>,
    #[validate(nested)]
    pub reviewer: Option<ModelChoiceRequest>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DefaultModelsResponse {
    pub spec_check: Option<ModelChoiceResponse>,
    pub author: Option<ModelChoiceResponse>,
    pub reviewer: Option<ModelChoiceResponse>,
    pub releaser: Option<ModelChoiceResponse>,
}

/// A role absent follows the default model.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileModelsResponse {
    pub spec_check: Option<ModelChoiceResponse>,
    pub author: Option<ModelChoiceResponse>,
    pub reviewer: Option<ModelChoiceResponse>,
}

/// A profile's budget: its amounts are numbers in its unit, dollars or whole tokens.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BudgetRequest {
    pub unit: BudgetUnitResponse,
    /// Covers every attempt at a ticket.
    pub per_ticket: Number,
    #[validate(range(min = 1, max = 100))]
    pub attempts: u32,
    /// Across every ticket, per day.
    pub per_day: Option<Number>,
    /// Across the tickets of a milestone.
    pub per_milestone: Option<Number>,
}

/// The defaults' budget: a profile's, and the release budget.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefaultBudgetRequest {
    pub unit: BudgetUnitResponse,
    pub per_ticket: Number,
    #[validate(range(min = 1, max = 100))]
    pub attempts: u32,
    pub per_day: Option<Number>,
    pub per_milestone: Option<Number>,
    /// The most one release run may spend.
    pub per_release: Number,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BudgetResponse {
    pub unit: BudgetUnitResponse,
    pub per_ticket: Number,
    pub attempts: u32,
    pub per_day: Option<Number>,
    pub per_milestone: Option<Number>,
    /// The defaults' only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_release: Option<Number>,
}

impl From<&ProfileSettings> for BudgetResponse {
    fn from(settings: &ProfileSettings) -> Self {
        let budget = &settings.budget;
        Self {
            unit: budget.unit.into(),
            per_ticket: budget.per_ticket.number(),
            attempts: budget.attempts.get(),
            per_day: budget.daily.map(Amount::number),
            per_milestone: budget.per_milestone.map(Amount::number),
            per_release: settings.per_release.map(Amount::number),
        }
    }
}

/// `number` as an amount in `unit`: 422 on `budget` for a negative one, or a fraction of a
/// token.
fn amount(unit: Unit, number: &Number) -> Result<Amount, ApiError> {
    let refused = |message: &str| ApiError::field("budget", message);
    match unit {
        Unit::Usd => number
            .as_f64()
            .filter(|usd| usd.is_finite() && *usd >= 0.0)
            .map(|usd| Amount::Usd(Usd(usd)))
            .ok_or_else(|| refused("amounts in dollars are zero or more")),
        Unit::Tokens => number
            .as_u64()
            .map(|tokens| Amount::Tokens(Tokens(tokens)))
            .ok_or_else(|| refused("amounts in tokens are whole numbers, zero or more")),
    }
}

fn budget(
    unit: BudgetUnitResponse,
    per_ticket: &Number,
    attempts: u32,
    per_day: Option<&Number>,
    per_milestone: Option<&Number>,
) -> Result<Budget, ApiError> {
    let unit = Unit::from(unit);
    Ok(Budget {
        unit,
        per_ticket: amount(unit, per_ticket)?,
        attempts: NonZeroU32::new(attempts)
            .ok_or_else(|| ApiError::field("budget", "one attempt at least"))?,
        daily: per_day.map(|n| amount(unit, n)).transpose()?,
        per_milestone: per_milestone.map(|n| amount(unit, n)).transpose()?,
    })
}

impl BudgetRequest {
    fn budget(&self) -> Result<Budget, ApiError> {
        budget(
            self.unit,
            &self.per_ticket,
            self.attempts,
            self.per_day.as_ref(),
            self.per_milestone.as_ref(),
        )
    }
}

/// The default models and budget of the workspace, both replaced.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateDefaultsRequest {
    #[validate(nested)]
    pub models: DefaultModelsRequest,
    #[validate(nested)]
    pub budget: DefaultBudgetRequest,
}

impl UpdateDefaultsRequest {
    fn settings(self) -> Result<ProfileSettings, ApiError> {
        let b = &self.budget;
        let budget = budget(
            b.unit,
            &b.per_ticket,
            b.attempts,
            b.per_day.as_ref(),
            b.per_milestone.as_ref(),
        )?;
        let per_release = amount(budget.unit, &b.per_release)?;
        let m = self.models;
        Ok(ProfileSettings {
            budget,
            per_release: Some(per_release),
            models: BTreeMap::from([
                (ModelRole::SpecCheck, m.spec_check.into()),
                (ModelRole::Author, m.author.into()),
                (ModelRole::Reviewer, m.reviewer.into()),
                (ModelRole::Releaser, m.releaser.into()),
            ]),
        })
    }
}

/// Lowercase letters, digits and inner hyphens, starting with a letter or a digit, 1 to 40;
/// not `defaults`, which names the workspace defaults where a profile name goes.
fn profile_name(value: &str) -> Result<(), ValidationError> {
    let shaped = (1..=40).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !value.starts_with('-');
    if !shaped {
        Err(ValidationError::new("profile_name")
            .with_message("lowercase letters, digits and hyphens, 1 to 40".into()))
    } else if value == super::tickets::DEFAULTS {
        Err(ValidationError::new("profile_name")
            .with_message("`defaults` names the workspace defaults".into()))
    } else {
        Ok(())
    }
}

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateProfileRequest {
    /// Fixed once created: lowercase letters, digits and hyphens, 1 to 40, not starting with a
    /// hyphen, and not `defaults`. A ticket takes the profile with the label
    /// `fournil::profile::<name>`.
    #[validate(custom(function = profile_name))]
    pub name: String,
    #[serde(default)]
    #[validate(nested)]
    pub models: ProfileModelsRequest,
    /// The defaults' budget when absent.
    #[validate(nested)]
    pub budget: Option<BudgetRequest>,
}

/// A profile's models and budget, both replaced. Its name stays.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateProfileRequest {
    #[serde(default)]
    #[validate(nested)]
    pub models: ProfileModelsRequest,
    #[validate(nested)]
    pub budget: BudgetRequest,
}

fn profile_models(models: ProfileModelsRequest) -> BTreeMap<ModelRole, ModelChoice> {
    [
        (ModelRole::SpecCheck, models.spec_check),
        (ModelRole::Author, models.author),
        (ModelRole::Reviewer, models.reviewer),
    ]
    .into_iter()
    .filter_map(|(role, choice)| Some((role, choice?.into())))
    .collect()
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DefaultsResponse {
    pub models: DefaultModelsResponse,
    /// `null` until the defaults are first set.
    pub budget: Option<BudgetResponse>,
    pub updated_at: Option<Time>,
}

/// A model with no price, as a budget in tokens shows why it counts tokens.
#[derive(Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnpricedModelResponse {
    pub provider_name: Option<String>,
    pub model: String,
}

/// The budget of the defaults or of a profile.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileBudgetResponse {
    /// `null` for the defaults, which tickets without a profile label and releases use.
    pub profile_name: Option<String>,
    pub budget: BudgetResponse,
    /// The models without a price it runs with, its own or those it follows: it cannot count
    /// in dollars while they stay.
    pub unpriced: Vec<UnpricedModelResponse>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileResponse {
    pub name: String,
    /// The label that gives a ticket this profile.
    pub label: String,
    pub models: ProfileModelsResponse,
    pub budget: BudgetResponse,
    pub created_at: Time,
    pub updated_at: Time,
}

fn choice(
    offer: &Offer,
    settings: &ProfileSettings,
    role: ModelRole,
) -> Option<ModelChoiceResponse> {
    settings.models.get(&role).map(|c| ModelChoiceResponse {
        provider_id: c.provider_id.to_string(),
        provider_name: offer.provider_name(c.provider_id).map(str::to_owned),
        model: c.model.clone(),
    })
}

fn defaults_response(offer: &Offer, defaults: Option<&Profile>) -> DefaultsResponse {
    let settings = defaults.map(|d| &d.settings);
    let model = |role| settings.and_then(|s| choice(offer, s, role));
    DefaultsResponse {
        models: DefaultModelsResponse {
            spec_check: model(ModelRole::SpecCheck),
            author: model(ModelRole::Author),
            reviewer: model(ModelRole::Reviewer),
            releaser: model(ModelRole::Releaser),
        },
        budget: settings.map(BudgetResponse::from),
        updated_at: defaults.map(|d| Time(d.updated_at)),
    }
}

fn profile_response(offer: &Offer, profile: Profile) -> ProfileResponse {
    let name = profile.name.unwrap_or_default();
    let settings = &profile.settings;
    ProfileResponse {
        label: format!("fournil::profile::{name}"),
        name,
        models: ProfileModelsResponse {
            spec_check: choice(offer, settings, ModelRole::SpecCheck),
            author: choice(offer, settings, ModelRole::Author),
            reviewer: choice(offer, settings, ModelRole::Reviewer),
        },
        budget: settings.into(),
        created_at: Time(profile.created_at),
        updated_at: Time(profile.updated_at),
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfilePath {
    pub profile_name: String,
}

async fn get_defaults(
    State(state): State<AppState>,
    seat: Seat,
) -> Result<Json<DefaultsResponse>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    let defaults = state
        .auth()?
        .accounts()
        .profiles()
        .defaults(seat.workspace.id)
        .await?;
    let offer = Offer::load(&state, seat.workspace.id).await?;
    Ok(Json(defaults_response(&offer, defaults.as_ref())))
}

async fn list_budgets(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ProfileBudgetResponse>>, ApiError> {
    seat.require(WorkspaceRole::Viewer)?;
    page.validate()?;
    let defaults = state
        .auth()?
        .accounts()
        .profiles()
        .defaults(seat.workspace.id)
        .await?;
    let profiles = all_profiles(&state, seat.workspace.id).await?;
    let offer = Offer::load(&state, seat.workspace.id).await?;
    let followed = defaults.as_ref().map(|d| &d.settings);
    let mut rows: Vec<ProfileBudgetResponse> = defaults
        .iter()
        .map(|d| ProfileBudgetResponse {
            profile_name: None,
            budget: (&d.settings).into(),
            unpriced: offer.unpriced(&d.settings, None),
        })
        .collect();
    rows.extend(profiles.into_iter().map(|p| {
        let empty = ProfileSettings {
            models: BTreeMap::new(),
            ..p.settings.clone()
        };
        ProfileBudgetResponse {
            unpriced: offer.unpriced(&p.settings, followed.or(Some(&empty))),
            budget: (&p.settings).into(),
            profile_name: p.name,
        }
    }));
    Ok(Json(page.page(rows, |row| row)))
}

async fn update_defaults(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<UpdateDefaultsRequest>, JsonRejection>,
) -> Result<Json<DefaultsResponse>, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let settings = body(request)?.settings()?;
    let offer = Offer::load(&state, seat.workspace.id).await?;
    offer
        .check(&settings, None)
        .map_err(|(field, message)| ApiError::field(field, message))?;
    let profiles = all_profiles(&state, seat.workspace.id).await?;
    let broken: Vec<String> = profiles
        .iter()
        .filter(|p| offer.check(&p.settings, Some(&settings)).is_err())
        .filter_map(|p| p.name.clone())
        .collect();
    if !broken.is_empty() {
        return Err(ApiError::UnpricedProfiles(broken));
    }
    let defaults = auth
        .accounts()
        .profiles()
        .set_defaults(seat.workspace.id, &settings)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        "set the default models and budget"
    );
    Ok(Json(defaults_response(&offer, Some(&defaults))))
}

async fn list_profiles(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ProfileResponse>>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    page.validate()?;
    let profiles = state
        .auth()?
        .accounts()
        .profiles()
        .profiles(seat.workspace.id, page.window())
        .await?;
    let offer = Offer::load(&state, seat.workspace.id).await?;
    Ok(Json(page.answer(profiles, |p| profile_response(&offer, p))))
}

async fn get_profile(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ProfilePath>,
) -> Result<Json<ProfileResponse>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    let profile = state
        .auth()?
        .accounts()
        .profiles()
        .profile(seat.workspace.id, &path.profile_name)
        .await?
        .ok_or_else(|| ApiError::NotFound("profile".into()))?;
    let offer = Offer::load(&state, seat.workspace.id).await?;
    Ok(Json(profile_response(&offer, profile)))
}

/// Checks a profile's `settings` against the offer and the defaults it follows.
async fn checked(
    state: &AppState,
    seat: &Seat,
    settings: &ProfileSettings,
) -> Result<Offer, ApiError> {
    let offer = Offer::load(state, seat.workspace.id).await?;
    let defaults = state
        .auth()?
        .accounts()
        .profiles()
        .defaults(seat.workspace.id)
        .await?;
    let empty = ProfileSettings {
        models: BTreeMap::new(),
        ..settings.clone()
    };
    let followed = defaults.as_ref().map_or(&empty, |d| &d.settings);
    offer
        .check(settings, Some(followed))
        .map_err(|(field, message)| ApiError::field(field, message))?;
    Ok(offer)
}

async fn create_profile(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<CreateProfileRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ProfileResponse>), ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let budget = match &request.budget {
        Some(budget) => budget.budget()?,
        None => {
            auth.accounts()
                .profiles()
                .defaults(seat.workspace.id)
                .await?
                .ok_or_else(|| {
                    ApiError::field("budget", "the workspace has no default budget to copy")
                })?
                .settings
                .budget
        }
    };
    let settings = ProfileSettings {
        budget,
        per_release: None,
        models: profile_models(request.models),
    };
    let offer = checked(&state, &seat, &settings).await?;
    let profile = auth
        .accounts()
        .profiles()
        .create(seat.workspace.id, &request.name, &settings)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        profile = request.name,
        "created a profile"
    );
    Ok((StatusCode::CREATED, Json(profile_response(&offer, profile))))
}

async fn update_profile(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ProfilePath>,
    headers: HeaderMap,
    request: Result<Json<UpdateProfileRequest>, JsonRejection>,
) -> Result<Json<ProfileResponse>, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let settings = ProfileSettings {
        budget: request.budget.budget()?,
        per_release: None,
        models: profile_models(request.models),
    };
    let offer = checked(&state, &seat, &settings).await?;
    let profile = auth
        .accounts()
        .profiles()
        .replace(seat.workspace.id, &path.profile_name, &settings)
        .await?
        .ok_or_else(|| ApiError::NotFound("profile".into()))?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        profile = path.profile_name,
        "changed a profile"
    );
    Ok(Json(profile_response(&offer, profile)))
}

async fn delete_profile(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ProfilePath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    auth.accounts()
        .profiles()
        .delete(seat.workspace.id, &path.profile_name)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        profile = path.profile_name,
        "deleted a profile"
    );
    Ok(StatusCode::NO_CONTENT)
}

impl From<store_postgres::profiles::ProfileError> for ApiError {
    fn from(error: store_postgres::profiles::ProfileError) -> Self {
        use store_postgres::profiles::ProfileError;
        match error {
            ProfileError::NameTaken => Self::NameTaken,
            ProfileError::UnknownProvider => {
                Self::field("models", "a provider is not one of the workspace's")
            }
            ProfileError::Store(error) => error.into(),
        }
    }
}

const CHANGE: &str = "`forbidden` for a member or a viewer, `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";
const RULES: &str = "`invalid`: a model its provider does not offer, or a dollar budget on a \
                     model with no price, its own or one it follows.";

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/workspaces/{workspaceSlug}/defaults",
            get_with(get_defaults, |op| {
                read(op.tag(TAG_PROFILES).summary("Read the defaults").description(
                    "Owners and admins. The model of each role, and the budget of tickets with no \
                     profile and of releases.",
                ))
            })
            .put_with(update_defaults, |op| {
                problem::<409>(
                    problem::<422>(
                        problem::<403>(
                            op.tag(TAG_PROFILES)
                                .summary("Replace the defaults")
                                .description(
                                    "Owners and admins. Every role's model, and the budget.",
                                )
                                .security_requirement(SCHEME_SESSION),
                            CHANGE,
                        ),
                        RULES,
                    ),
                    "`unpriced-profiles`: dollar profiles would follow a model with no price; \
                     `detail` names them.",
                )
            }),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/budgets",
            get_with(list_budgets, |op| {
                read(op.tag(TAG_PROFILES).summary("List the budgets").description(
                    "Every member and viewer. The defaults' budget first, then each profile's \
                     by name, with the models without a price each runs with.",
                ))
            }),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/profiles",
            get_with(list_profiles, |op| {
                read(
                    op.tag(TAG_PROFILES)
                        .summary("List the profiles")
                        .description("Owners and admins. By name."),
                )
            })
            .post_with(create_profile, |op| {
                problem::<409>(
                    problem::<422>(
                        problem::<403>(
                            op.tag(TAG_PROFILES)
                                .summary("Create a profile")
                                .description(
                                    "Owners and admins. Its name is fixed once created. Without \
                                     a budget, it copies the defaults'.",
                                )
                                .security_requirement(SCHEME_SESSION)
                                .response::<201, Json<ProfileResponse>>(),
                            CHANGE,
                        ),
                        RULES,
                    ),
                    "`name-taken`: another profile has this name.",
                )
            }),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/profiles/{profileName}",
            get_with(get_profile, |op| {
                read(
                    op.tag(TAG_PROFILES)
                        .summary("Read a profile")
                        .description("Owners and admins."),
                )
            })
            .put_with(update_profile, |op| {
                problem::<422>(
                    problem::<403>(
                        op.tag(TAG_PROFILES)
                            .summary("Replace a profile's models and budget")
                            .description("Owners and admins. Its name stays.")
                            .security_requirement(SCHEME_SESSION),
                        CHANGE,
                    ),
                    RULES,
                )
            })
            .delete_with(delete_profile, |op| {
                problem::<403>(
                    op.tag(TAG_PROFILES)
                        .summary("Delete a profile")
                        .description("Owners and admins. 204 for one gone already.")
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    CHANGE,
                )
            }),
        )
}
