use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::{Path, Query};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{Page, PageQuery};
use super::{TAG_PROJECTS, read};
use crate::error::ApiError;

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

async fn list_projects(
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ProjectResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

async fn get_project(Path(_): Path<ProjectPath>) -> Result<Json<ProjectResponse>, ApiError> {
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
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
