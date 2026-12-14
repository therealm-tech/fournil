use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, Query, State};
use domain::config::ProjectConfig;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{Page, PageQuery};
use super::{TAG_PROJECTS, read};
use crate::access::Viewer;
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::View;

/// A project the caller can read a repository of, or could once logged in to one more forge.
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

/// The operator's spending caps, which apply to every project.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BudgetsResponse {
    pub per_ticket_usd: f64,
    pub attempts: u32,
    pub daily_usd: Option<f64>,
    pub per_milestone_usd: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPath {
    pub project_name: String,
}

/// The project, when the caller can read one of its repositories, or log in to the forge of
/// one: so that a project held on forges the caller has not logged in to shows, asking for it.
fn project(view: &View<'_>, project: &ProjectConfig) -> Option<ProjectResponse> {
    let readable = view.repositories_of(project).count();
    let login_needed: BTreeSet<_> = project
        .repositories
        .iter()
        .map(|r| &r.forge)
        .filter(|f| view.viewer.needs_login(f))
        .map(|f| f.0.clone())
        .collect();
    if readable == 0 && login_needed.is_empty() {
        return None;
    }
    let budgets = &view.config.budgets;
    Some(ProjectResponse {
        name: project.name.clone(),
        repositories: u32::try_from(readable).unwrap_or(u32::MAX),
        login_needed: login_needed.into_iter().collect(),
        budgets: BudgetsResponse {
            per_ticket_usd: budgets.per_ticket.0,
            attempts: budgets.attempts.get(),
            daily_usd: budgets.daily.map(|d| d.0),
            per_milestone_usd: budgets.per_milestone.map(|m| m.0),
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
