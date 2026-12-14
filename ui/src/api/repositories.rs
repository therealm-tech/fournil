use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::{Path, Query, State};
use domain::config::RepositoryConfig;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{Page, PageQuery};
use super::{TAG_REPOSITORIES, read};
use crate::access::Viewer;
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::{View, parse_repository_id, repository_id};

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

fn repository(view: &View<'_>, config: &RepositoryConfig) -> RepositoryResponse {
    let repo = config.repo();
    let active_runs = view
        .runs()
        .filter(|r| r.is_active() && r.repository.as_ref() == Some(&repo))
        .count();
    RepositoryResponse {
        id: repository_id(&repo),
        forge_id: repo.forge.0.clone(),
        path: repo.path.clone(),
        url: view.repository_url(&repo),
        project_name: view.project_of(&repo).map_or_default(|p| p.name.clone()),
        concurrency: config.concurrency.get(),
        active_runs: u32::try_from(active_runs).unwrap_or(u32::MAX),
        auto_merge: config.auto_merge,
        auto_release: config.auto_release.enabled,
    }
}

async fn list_repositories(
    State(state): State<AppState>,
    viewer: Viewer,
    Query(query): Query<RepositoriesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<RepositoryResponse>>, ApiError> {
    page.validate()?;
    let needle = query.q.as_deref().map(str::to_lowercase);
    let answer = state.with_view(&viewer, |view| {
        let mut repositories: Vec<_> = view
            .config
            .projects
            .iter()
            .filter(|p| query.project_name.as_ref().is_none_or(|n| *n == p.name))
            .flat_map(|p| &p.repositories)
            .filter(|r| view.viewer.can_read(&r.repo()))
            .filter(|r| {
                needle
                    .as_ref()
                    .is_none_or(|n| r.path.to_lowercase().contains(n.as_str()))
            })
            .collect();
        repositories.sort_by(|a, b| (&a.path, &a.forge).cmp(&(&b.path, &b.forge)));
        page.page(repositories, |r| repository(view, r))
    });
    Ok(Json(answer))
}

async fn get_repository(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(path): Path<RepositoryPath>,
) -> Result<Json<RepositoryResponse>, ApiError> {
    let not_found = || ApiError::NotFound(format!("repository {}", path.repository_id));
    let repo = parse_repository_id(&path.repository_id).ok_or_else(not_found)?;
    state
        .with_view(&viewer, |view| {
            view.repository(&repo).map(|r| repository(view, r))
        })
        .map(Json)
        .ok_or_else(not_found)
}

pub fn routes() -> ApiRouter<AppState> {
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
