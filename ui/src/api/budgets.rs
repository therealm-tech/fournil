//! The workspace's named budgets, in dollars, which its defaults and its profiles pick.

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use domain::run::Usd;
use jiff::tz::TimeZone;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::budgets::{BudgetError, BudgetSettings, StoredBudget};
use store_postgres::profiles::Profile;
use store_postgres::workspaces::WorkspaceRole;
use uuid::Uuid;
use validator::{Validate, ValidationError};

use super::profiles::all_profiles;
use super::shared::{CostResponse, Page, PageQuery, Time, body};
use super::workspaces::named;
use super::{SCHEME_SESSION, TAG_BUDGETS, from_ui, problem, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::Spent;

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BudgetResponse {
    pub id: String,
    pub name: String,
    /// The most every run of a ticket spends together; `null` for no limit.
    pub per_ticket_usd: Option<f64>,
    /// The most the tickets of everything that picks it spend together in a day, UTC; `null`
    /// for no limit.
    pub per_day_usd: Option<f64>,
    /// What the runs started today, UTC, and counted in it spent.
    pub spent_today: CostResponse,
    /// Whether the workspace defaults pick it.
    pub used_by_defaults: bool,
    /// The profiles that pick it, by name.
    pub profile_names: Vec<String>,
    pub created_at: Time,
    pub updated_at: Time,
}

/// Dollars, zero or more.
fn dollars(usd: f64) -> Result<(), ValidationError> {
    if usd.is_finite() && usd >= 0.0 {
        Ok(())
    } else {
        Err(ValidationError::new("dollars").with_message("dollars are zero or more".into()))
    }
}

fn one_amount(
    per_ticket_usd: Option<f64>,
    per_day_usd: Option<f64>,
) -> Result<(), ValidationError> {
    if per_ticket_usd.or(per_day_usd).is_some() {
        Ok(())
    } else {
        Err(ValidationError::new("amount")
            .with_message("set an amount per ticket, per day, or both".into()))
    }
}

fn creates_one_amount(request: &CreateBudgetRequest) -> Result<(), ValidationError> {
    one_amount(request.per_ticket_usd, request.per_day_usd)
}

fn keeps_one_amount(request: &UpdateBudgetRequest) -> Result<(), ValidationError> {
    one_amount(request.per_ticket_usd, request.per_day_usd)
}

/// A budget to create: at least one amount.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[validate(schema(function = creates_one_amount))]
pub struct CreateBudgetRequest {
    #[validate(length(max = 80), custom(function = named))]
    pub name: String,
    /// No limit when absent.
    #[validate(custom(function = dollars))]
    pub per_ticket_usd: Option<f64>,
    /// No limit when absent.
    #[validate(custom(function = dollars))]
    pub per_day_usd: Option<f64>,
}

/// A budget's name and amounts, all replaced: at least one amount.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[validate(schema(function = keeps_one_amount))]
pub struct UpdateBudgetRequest {
    #[validate(length(max = 80), custom(function = named))]
    pub name: String,
    /// No limit when absent.
    #[validate(custom(function = dollars))]
    pub per_ticket_usd: Option<f64>,
    /// No limit when absent.
    #[validate(custom(function = dollars))]
    pub per_day_usd: Option<f64>,
}

fn settings(
    name: &str,
    per_ticket_usd: Option<f64>,
    per_day_usd: Option<f64>,
) -> BudgetSettings<'_> {
    BudgetSettings {
        name: name.trim(),
        per_ticket: per_ticket_usd.map(Usd),
        daily: per_day_usd.map(Usd),
    }
}

impl From<BudgetError> for ApiError {
    fn from(error: BudgetError) -> Self {
        match error {
            BudgetError::NameTaken => Self::NameTaken,
            BudgetError::InUse => Self::BudgetInUse(Vec::new()),
            BudgetError::Store(error) => error.into(),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BudgetPath {
    pub budget_id: Uuid,
}

/// What the budgets of a workspace are shown with: who picks each, and what each spent today.
struct Uses {
    defaults: Option<Uuid>,
    profiles: Vec<Profile>,
    today: HashMap<Uuid, Spent>,
}

impl Uses {
    async fn load(state: &AppState, seat: &Seat) -> Result<Self, ApiError> {
        let store = state.auth()?.accounts().profiles();
        let defaults = store.defaults(seat.workspace.id).await?;
        let profiles = all_profiles(state, seat.workspace.id).await?;
        let today = state.with_view(seat, |view| {
            let day = TimeZone::UTC.to_datetime(view.now).date();
            let mut today: HashMap<Uuid, Spent> = HashMap::new();
            for run in view.runs() {
                if let Some(budget) = run.budget
                    && TimeZone::UTC.to_datetime(run.started_at).date() == day
                {
                    today.entry(budget).or_default().add(run);
                }
            }
            today
        });
        Ok(Self {
            defaults: defaults.and_then(|d| d.settings.budget_id),
            profiles,
            today,
        })
    }

    fn profile_names(&self, budget: Uuid) -> Vec<String> {
        self.profiles
            .iter()
            .filter(|p| p.settings.budget_id == Some(budget))
            .filter_map(|p| p.name.clone())
            .collect()
    }

    /// Everything that picks `budget`, by name: `defaults` first.
    fn holders(&self, budget: Uuid) -> Vec<String> {
        let defaults = (self.defaults == Some(budget)).then(|| "defaults".to_owned());
        defaults
            .into_iter()
            .chain(self.profile_names(budget))
            .collect()
    }

    fn answer(&self, stored: StoredBudget) -> BudgetResponse {
        let id = stored.budget.id;
        BudgetResponse {
            id: id.to_string(),
            name: stored.budget.name,
            per_ticket_usd: stored.budget.per_ticket.map(|usd| usd.0),
            per_day_usd: stored.budget.daily.map(|usd| usd.0),
            spent_today: self.today.get(&id).copied().unwrap_or_default().into(),
            used_by_defaults: self.defaults == Some(id),
            profile_names: self.profile_names(id),
            created_at: Time(stored.created_at),
            updated_at: Time(stored.updated_at),
        }
    }
}

async fn list_budgets(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<BudgetResponse>>, ApiError> {
    seat.require(WorkspaceRole::Viewer)?;
    page.validate()?;
    let budgets = state
        .auth()?
        .accounts()
        .budgets()
        .budgets(seat.workspace.id, page.window())
        .await?;
    let uses = Uses::load(&state, &seat).await?;
    Ok(Json(page.answer(budgets, |budget| uses.answer(budget))))
}

async fn get_budget(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<BudgetPath>,
) -> Result<Json<BudgetResponse>, ApiError> {
    seat.require(WorkspaceRole::Viewer)?;
    let budget = state
        .auth()?
        .accounts()
        .budgets()
        .budget(seat.workspace.id, path.budget_id)
        .await?
        .ok_or_else(|| ApiError::NotFound("budget".into()))?;
    let uses = Uses::load(&state, &seat).await?;
    Ok(Json(uses.answer(budget)))
}

async fn create_budget(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<CreateBudgetRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<BudgetResponse>), ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let settings = settings(&request.name, request.per_ticket_usd, request.per_day_usd);
    let budget = auth
        .accounts()
        .budgets()
        .create(seat.workspace.id, settings)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        budget = %budget.budget.id,
        per_ticket_usd = ?request.per_ticket_usd,
        per_day_usd = ?request.per_day_usd,
        "created a budget"
    );
    let uses = Uses::load(&state, &seat).await?;
    Ok((StatusCode::CREATED, Json(uses.answer(budget))))
}

async fn update_budget(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<BudgetPath>,
    headers: HeaderMap,
    request: Result<Json<UpdateBudgetRequest>, JsonRejection>,
) -> Result<Json<BudgetResponse>, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let settings = settings(&request.name, request.per_ticket_usd, request.per_day_usd);
    let budget = auth
        .accounts()
        .budgets()
        .replace(seat.workspace.id, path.budget_id, settings)
        .await?
        .ok_or_else(|| ApiError::NotFound("budget".into()))?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        budget = %path.budget_id,
        per_ticket_usd = ?request.per_ticket_usd,
        per_day_usd = ?request.per_day_usd,
        "changed a budget"
    );
    let uses = Uses::load(&state, &seat).await?;
    Ok(Json(uses.answer(budget)))
}

async fn delete_budget(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<BudgetPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let holders = Uses::load(&state, &seat).await?.holders(path.budget_id);
    if !holders.is_empty() {
        return Err(ApiError::BudgetInUse(holders));
    }
    auth.accounts()
        .budgets()
        .delete(seat.workspace.id, path.budget_id)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        budget = %path.budget_id,
        "deleted a budget"
    );
    Ok(StatusCode::NO_CONTENT)
}

const CHANGE: &str = "`forbidden` for a member or a viewer, `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";
const RULES: &str = "`invalid`: no amount, a negative one, or no name.";
const TAKEN: &str = "`name-taken`: another budget has this name.";

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/workspaces/{workspaceSlug}/budgets",
            get_with(list_budgets, |op| {
                read(op.tag(TAG_BUDGETS).summary("List the budgets").description(
                    "Every member and viewer. By name, with what picks each and what it spent \
                     today.",
                ))
            })
            .post_with(create_budget, |op| {
                let op = op
                    .tag(TAG_BUDGETS)
                    .summary("Create a budget")
                    .description("Owners and admins. Nothing counts in it until picked.")
                    .security_requirement(SCHEME_SESSION)
                    .response::<201, Json<BudgetResponse>>();
                let op = problem::<403>(op, CHANGE);
                let op = problem::<422>(op, RULES);
                problem::<409>(op, TAKEN)
            }),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/budgets/{budgetId}",
            get_with(get_budget, |op| {
                read(
                    op.tag(TAG_BUDGETS)
                        .summary("Read a budget")
                        .description("Every member and viewer."),
                )
            })
            .put_with(update_budget, |op| {
                let op = op
                    .tag(TAG_BUDGETS)
                    .summary("Replace a budget's name and amounts")
                    .description(
                        "Owners and admins. The new amounts bound the runs that start after the \
                         change; the new day also stops those going once it is spent.",
                    )
                    .security_requirement(SCHEME_SESSION);
                let op = problem::<403>(op, CHANGE);
                let op = problem::<422>(op, RULES);
                problem::<409>(op, TAKEN)
            })
            .delete_with(delete_budget, |op| {
                let op = op
                    .tag(TAG_BUDGETS)
                    .summary("Delete a budget")
                    .description("Owners and admins. 204 for one gone already.")
                    .security_requirement(SCHEME_SESSION)
                    .response::<204, ()>();
                let op = problem::<403>(op, CHANGE);
                problem::<409>(
                    op,
                    "`budget-in-use`: the defaults or a profile pick it; `detail` names them.",
                )
            }),
        )
}
