use aide::axum::ApiRouter;
use aide::axum::routing::get_with;

use axum::Json;
use axum::extract::{Path, Query, State};
use domain::config::ProjectConfig;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{Page, PageQuery};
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

/// The attempts and the spending caps of the workspace's defaults.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BudgetsResponse {
    pub attempts: u32,
    /// `null` for no limit.
    pub per_ticket_usd: Option<f64>,
    /// Shared with every profile that picks the same budget; `null` for no limit.
    pub per_day_usd: Option<f64>,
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
        budgets: view.budgets.defaults.as_ref().map(|terms| BudgetsResponse {
            attempts: terms.attempts.get(),
            per_ticket_usd: terms.per_ticket_usd(),
            per_day_usd: terms.budget.as_ref().and_then(|b| b.daily).map(|usd| usd.0),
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
