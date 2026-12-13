use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::{Path, Query};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{Page, PageQuery};
use super::{TAG_REPOSITORIES, read};
use crate::error::ApiError;

/// A repository fournil manages, which the caller can read.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryResponse {
    /// Opaque; percent-encode it as one path segment.
    pub id: String,
    pub forge_id: String,
    /// `owner/name` on GitHub, `group/subgroup/project` on GitLab.
    pub path: String,
    pub url: String,
    pub project_name: String,
    /// How many runs it may have at once.
    pub concurrency: u32,
    pub active_runs: u32,
    pub auto_merge: bool,
    pub auto_release: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepositoriesQuery {
    pub project_name: Option<String>,
    /// Matches part of the path, case ignored.
    pub q: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryPath {
    pub repository_id: String,
}

async fn list_repositories(
    Query(_): Query<RepositoriesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<RepositoryResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

async fn get_repository(
    Path(_): Path<RepositoryPath>,
) -> Result<Json<RepositoryResponse>, ApiError> {
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .api_route(
            "/repositories",
            get_with(list_repositories, |op| {
                read(
                    op.tag(TAG_REPOSITORIES)
                        .summary("List the repositories")
                        .description("Sorted by path."),
                )
            }),
        )
        .api_route(
            "/repositories/{repositoryId}",
            get_with(get_repository, |op| {
                read(op.tag(TAG_REPOSITORIES).summary("Read a repository"))
            }),
        )
}
