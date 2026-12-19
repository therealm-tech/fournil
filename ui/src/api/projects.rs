use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, Query, State};
use domain::budget::Unit;
use domain::config::ProjectConfig;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{AmountResponse, Page, PageQuery};
use super::{TAG_PROJECTS, read};
use crate::access::Viewer;
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::View;

/// A project the caller can read at least one repository of.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectResponse {
    pub name: String,
    /// The repositories of the project the caller can read.
    pub repositories: u32,
    /// The forges holding repositories of the project that the caller has not logged in to:
    /// those repositories stay hidden until they do.
    pub login_needed: Vec<String>,
    pub budgets: BudgetsResponse,
}

/// The operator's spending caps, which apply to every project, all in one unit.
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

/// The project, when the caller can read one of its repositories.
fn project(view: &View<'_>, project: &ProjectConfig) -> Option<ProjectResponse> {
    let readable = view.repositories_of(project).count();
    if readable == 0 {
        return None;
    }
    let login_needed: BTreeSet<_> = project
        .repositories
        .iter()
        .map(|r| &r.forge)
        .filter(|f| view.viewer.needs_login(f))
        .map(|f| f.0.clone())
        .collect();
    let budgets = &view.config.budgets;
    Some(ProjectResponse {
        name: project.name.clone(),
        repositories: u32::try_from(readable).unwrap_or(u32::MAX),
        login_needed: login_needed.into_iter().collect(),
        budgets: BudgetsResponse {
            unit: budgets.unit.into(),
            per_ticket: budgets.per_ticket.into(),
            attempts: budgets.attempts.get(),
            daily: budgets.daily.map(Into::into),
            per_milestone: budgets.per_milestone.map(Into::into),
        },
    })
}

async fn list_projects(
    State(state): State<AppState>,
    viewer: Viewer,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ProjectResponse>>, ApiError> {
    page.validate()?;
    let projects = state.with_view(&viewer, |view| {
        view.config
            .projects
            .iter()
            .filter_map(|p| project(view, p))
            .collect()
    });
    Ok(Json(page.page(projects, |p| p)))
}

async fn get_project(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(path): Path<ProjectPath>,
) -> Result<Json<ProjectResponse>, ApiError> {
    state
        .with_view(&viewer, |view| {
            view.config
                .projects
                .iter()
                .find(|p| p.name == path.project_name)
                .and_then(|p| project(view, p))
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
