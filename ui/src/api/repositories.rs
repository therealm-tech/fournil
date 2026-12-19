use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use domain::config::RepositoryConfig;
use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::workspaces::WorkspaceRole;
use validator::Validate;

use super::shared::{Page, PageQuery};
use super::{SCHEME_SESSION, TAG_REPOSITORIES, from_ui, problem, read};
use crate::access::Seat;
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

/// Who holds a repository the workspace could attach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum HolderResponse {
    /// This workspace.
    This,
    /// Another workspace, which stays unnamed.
    Other,
    /// No workspace: it can be attached.
    None,
}

/// A repository the instance reaches, which a workspace may attach.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReachableRepositoryResponse {
    /// Opaque; percent-encode it as one path segment.
    pub id: String,
    pub forge_id: String,
    pub path: String,
    pub url: String,
    pub holder: HolderResponse,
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

async fn list_reachable(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ReachableRepositoryResponse>>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    page.validate()?;
    let holdings = state.auth()?.accounts().workspaces().holdings().await?;
    let answer = state.with_view(&seat, |view| {
        let mut repositories: Vec<_> = view
            .config
            .projects
            .iter()
            .flat_map(|p| &p.repositories)
            .map(RepositoryConfig::repo)
            .collect();
        repositories.sort_by(|a, b| (&a.path, &a.forge).cmp(&(&b.path, &b.forge)));
        page.page(repositories, |repo| {
            let holder = holdings
                .iter()
                .find(|h| h.forge == repo.forge.0 && h.path == repo.path)
                .map_or(HolderResponse::None, |h| {
                    if h.workspace_id == seat.workspace.id {
                        HolderResponse::This
                    } else {
                        HolderResponse::Other
                    }
                });
            ReachableRepositoryResponse {
                id: repository_id(&repo),
                forge_id: repo.forge.0.clone(),
                url: view.repository_url(&repo),
                path: repo.path,
                holder,
            }
        })
    });
    Ok(Json(answer))
}

/// A repository of the instance's configuration, which a workspace may hold.
fn reachable(state: &AppState, path: &RepositoryPath) -> Result<domain::repo::RepoRef, ApiError> {
    parse_repository_id(&path.repository_id)
        .filter(|repo| state.config().repository(repo).is_some())
        .ok_or_else(|| ApiError::NotFound(format!("repository {}", path.repository_id)))
}

async fn attach_repository(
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
        .attach(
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

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/reachable-repositories",
            get_with(list_reachable, |op| {
                read(
                    op.tag(TAG_REPOSITORIES)
                        .summary("List the repositories the workspace may attach")
                        .description(
                            "Owners and admins. Every repository the instance manages, sorted \
                             by path, and who holds it: a repository is in one workspace at a \
                             time.",
                        ),
                )
            }),
        )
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
            })
            .put_with(attach_repository, |op| {
                problem::<409>(
                    problem::<403>(
                        op.tag(TAG_REPOSITORIES)
                            .summary("Attach a repository")
                            .description(
                                "The workspace's tickets on it start from now on, and its \
                                 history from now on is the workspace's. Attaching one held \
                                 already changes nothing.",
                            )
                            .security_requirement(SCHEME_SESSION)
                            .response::<204, ()>(),
                        ADMINS,
                    ),
                    "`held-elsewhere`: another workspace holds it.",
                )
            })
            .delete_with(detach_repository, |op| {
                problem::<403>(
                    op.tag(TAG_REPOSITORIES)
                        .summary("Detach a repository")
                        .description(
                            "No ticket of it starts any more. What it did while the workspace \
                             held it stays readable.",
                        )
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    ADMINS,
                )
            }),
        )
}
