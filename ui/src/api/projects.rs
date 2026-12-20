use aide::axum::ApiRouter;
use aide::axum::routing::get_with;

use axum::Json;
use axum::extract::{Path, Query, State};
use domain::budget::Unit;
use domain::config::ProjectConfig;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{AmountResponse, Page, PageQuery};
use super::{TAG_PROJECTS, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::View;

/// A project with a repository the workspace holds or held.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectResponse {
    pub name: String,
    /// The repositories of the project the workspace holds or held.
    pub repositories: u32,
    /// The workspace defaults' caps, which tickets without a profile label count against;
    /// `null` until the workspace has defaults.
    pub budgets: Option<BudgetsResponse>,
    /// Whether the workspace's defaults set a model for every role: until they do, Fournil
    /// starts no work in it.
    pub default_models: bool,
}

/// Spending caps, all in one unit.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BudgetsResponse {
    pub unit: UnitResponse,
    pub per_ticket: AmountResponse,
    pub attempts: u32,
    pub daily: Option<AmountResponse>,
    pub per_milestone: Option<AmountResponse>,
}

/// What the budgets count: every run of a ticket counts in it, whichever its role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum UnitResponse {
    Usd,
    Tokens,
}

impl From<Unit> for UnitResponse {
    fn from(unit: Unit) -> Self {
        match unit {
            Unit::Usd => Self::Usd,
            Unit::Tokens => Self::Tokens,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPath {
    pub project_name: String,
}

fn project(view: &View<'_>, project: &ProjectConfig) -> ProjectResponse {
    let readable = view.repositories_of(project).count();
    ProjectResponse {
        name: project.name.clone(),
        repositories: u32::try_from(readable).unwrap_or(u32::MAX),
        budgets: view
            .budgets
            .defaults
            .as_ref()
            .map(|budget| BudgetsResponse {
                unit: budget.unit.into(),
                per_ticket: budget.per_ticket.into(),
                attempts: budget.attempts.get(),
                daily: budget.daily.map(Into::into),
                per_milestone: budget.per_milestone.map(Into::into),
            }),
        default_models: view.budgets.default_models,
    }
}

async fn list_projects(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ProjectResponse>>, ApiError> {
    page.validate()?;
    let projects = state.with_view(&seat, |view| {
        view.projects().map(|p| project(view, p)).collect()
    });
    Ok(Json(page.page(projects, |p| p)))
}

async fn get_project(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ProjectPath>,
) -> Result<Json<ProjectResponse>, ApiError> {
    state
        .with_view(&seat, |view| {
            view.projects()
                .find(|p| p.name == path.project_name)
                .map(|p| project(view, p))
        })
        .map(Json)
        .ok_or_else(|| ApiError::NotFound(format!("project {}", path.project_name)))
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/projects",
            get_with(list_projects, |op| {
                read(op.tag(TAG_PROJECTS).summary("List the projects"))
            }),
        )
        .api_route(
            "/projects/{projectName}",
            get_with(get_project, |op| {
                read(op.tag(TAG_PROJECTS).summary("Read a project"))
            }),
        )
}
