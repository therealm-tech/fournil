use aide::axum::ApiRouter;
use aide::axum::routing::{get_with, put_with};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use domain::config::RepositoryConfig;
use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::workspaces::WorkspaceRole;
use validator::Validate;

use super::shared::{Page, PageQuery, body};
use super::{ADMIN, SCHEME_SESSION, TAG_REPOSITORIES, from_ui, problem, read};
use crate::access::{InstanceAdmin, Seat};
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::{View, parse_repository_id, repository_id, repository_url};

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

/// A repository of the configuration, as an instance admin sees it to attach it.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceRepositoryResponse {
    /// Opaque; percent-encode it as one path segment.
    pub id: String,
    pub forge_id: String,
    pub path: String,
    pub url: String,
    /// The workspace that holds it, absent while none does.
    pub workspace: Option<HolderResponse>,
}

/// The workspace that holds a repository.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HolderResponse {
    pub id: String,
    pub slug: String,
    pub name: String,
}

/// The workspace to hold a repository.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateRepositoryWorkspaceRequest {
    /// Its current slug, or an earlier one.
    #[validate(custom(function = super::workspaces::slug))]
    pub workspace_slug: String,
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
    seat: Seat,
    Query(query): Query<RepositoriesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<RepositoryResponse>>, ApiError> {
    page.validate()?;
    let needle = query.q.as_deref().map(str::to_lowercase);
    let answer = state.with_view(&seat, |view| {
        let mut repositories: Vec<_> = view
            .held()
            .filter(|r| {
                query
                    .project_name
                    .as_ref()
                    .is_none_or(|n| view.project_of(&r.repo()).is_some_and(|p| p.name == *n))
            })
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
    seat: Seat,
    Path(path): Path<RepositoryPath>,
) -> Result<Json<RepositoryResponse>, ApiError> {
    let not_found = || ApiError::NotFound(format!("repository {}", path.repository_id));
    let repo = parse_repository_id(&path.repository_id).ok_or_else(not_found)?;
    state
        .with_view(&seat, |view| {
            view.repository(&repo).map(|r| repository(view, r))
        })
        .map(Json)
        .ok_or_else(not_found)
}

async fn list_instance_repositories(
    State(state): State<AppState>,
    InstanceAdmin(_): InstanceAdmin,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<InstanceRepositoryResponse>>, ApiError> {
    page.validate()?;
    let holdings = state.auth()?.accounts().workspaces().holdings().await?;
    let config = state.config();
    let mut repositories: Vec<_> = config
        .projects
        .iter()
        .flat_map(|p| &p.repositories)
        .map(RepositoryConfig::repo)
        .collect();
    repositories.sort_by(|a, b| (&a.path, &a.forge).cmp(&(&b.path, &b.forge)));
    Ok(Json(page.page(repositories, |repo| {
        let workspace = holdings
            .iter()
            .find(|h| h.forge == repo.forge.0 && h.path == repo.path)
            .map(|h| HolderResponse {
                id: h.workspace_id.to_string(),
                slug: h.workspace_slug.clone(),
                name: h.workspace_name.clone(),
            });
        InstanceRepositoryResponse {
            id: repository_id(&repo),
            forge_id: repo.forge.0.clone(),
            url: repository_url(config, &repo),
            path: repo.path,
            workspace,
        }
    })))
}

/// A repository of the instance's configuration, which a workspace may hold.
fn reachable(state: &AppState, path: &RepositoryPath) -> Result<domain::repo::RepoRef, ApiError> {
    parse_repository_id(&path.repository_id)
        .filter(|repo| state.config().repository(repo).is_some())
        .ok_or_else(|| ApiError::NotFound(format!("repository {}", path.repository_id)))
}

async fn attach_repository(
    State(state): State<AppState>,
    InstanceAdmin(caller): InstanceAdmin,
    Path(path): Path<RepositoryPath>,
    headers: HeaderMap,
    request: Result<Json<UpdateRepositoryWorkspaceRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let repo = reachable(&state, &path)?;
    let workspaces = auth.accounts().workspaces();
    let workspace = workspaces
        .by_slug(&request.workspace_slug)
        .await?
        .ok_or_else(|| ApiError::NotFound("workspace".into()))?;
    workspaces
        .attach(workspace.id, &repo.forge.0, &repo.path, Timestamp::now())
        .await?;
    tracing::info!(
        user = %caller.user.id,
        workspace = %workspace.id,
        repository = %repository_id(&repo),
        "attached a repository"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn detach_repository(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<RepositoryPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let repo = reachable(&state, &path)?;
    auth.accounts()
        .workspaces()
        .detach(
            seat.workspace.id,
            &repo.forge.0,
            &repo.path,
            Timestamp::now(),
        )
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        repository = %repository_id(&repo),
        "detached a repository"
    );
    Ok(StatusCode::NO_CONTENT)
}

const ADMINS: &str = "`forbidden` for a member or a viewer, `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";

/// The repositories of the instance, which its admins attach to workspaces.
pub fn instance_routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/repositories",
            get_with(list_instance_repositories, |op| {
                problem::<403>(
                    op.tag(TAG_REPOSITORIES)
                        .summary("List the instance's repositories")
                        .description(
                            "Instance admins. Every repository of the configuration, sorted by \
                             path, and the workspace that holds it: a repository is in one \
                             workspace at a time.",
                        )
                        .security_requirement(SCHEME_SESSION),
                    ADMIN,
                )
            }),
        )
        .api_route(
            "/repositories/{repositoryId}/workspace",
            put_with(attach_repository, |op| {
                let op = op
                    .tag(TAG_REPOSITORIES)
                    .summary("Attach a repository to a workspace")
                    .description(
                        "Instance admins. The workspace's tickets on it start from now on, and \
                         its history from now on is the workspace's. Attaching it to the \
                         workspace that holds it changes nothing; the workspace's owners and \
                         admins detach it.",
                    )
                    .security_requirement(SCHEME_SESSION)
                    .response::<204, ()>();
                let op = problem::<403>(op, ADMIN);
                let op = problem::<404>(op, "No such repository or workspace.");
                problem::<409>(op, "`held-elsewhere`: another workspace holds it.")
            }),
        )
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/repositories",
            get_with(list_repositories, |op| {
                read(
                    op.tag(TAG_REPOSITORIES)
                        .summary("List the repositories")
                        .description("Those the workspace holds, sorted by path."),
                )
            }),
        )
        .api_route(
            "/repositories/{repositoryId}",
            get_with(get_repository, |op| {
                read(
                    op.tag(TAG_REPOSITORIES)
                        .summary("Read a repository")
                        .description("One the workspace holds or held."),
                )
            })
            .delete_with(detach_repository, |op| {
                problem::<403>(
                    op.tag(TAG_REPOSITORIES)
                        .summary("Detach a repository")
                        .description(
                            "Owners and admins. No ticket of it starts any more. What it did \
                             while the workspace held it stays readable; an instance admin \
                             attaches it again.",
                        )
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    ADMINS,
                )
            }),
        )
}
