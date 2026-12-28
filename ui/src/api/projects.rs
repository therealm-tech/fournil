use aide::axum::ApiRouter;
use aide::axum::routing::{get_with, put_with};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::projects::ProjectError;
use store_postgres::workspaces::WorkspaceRole;
use uuid::Uuid;
use validator::Validate;

use super::shared::{Page, PageQuery, body};
use super::workspaces::named;
use super::{SCHEME_SESSION, TAG_PROJECTS, from_ui, problem, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::{ScopeProject, View};

/// A project of the workspace: the repositories whose tickets may depend on one another and
/// whose agents share facts.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectResponse {
    pub id: String,
    pub name: String,
    /// Whether a repository in no other project joins it. It cannot be deleted.
    pub is_default: bool,
    /// How many repositories the workspace manages in it, or managed.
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
    pub project_id: Uuid,
}

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateProjectRequest {
    #[validate(length(max = 80), custom(function = named))]
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateProjectRequest {
    #[validate(length(max = 80), custom(function = named))]
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateDefaultProjectRequest {
    pub project_id: Uuid,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedProjectResponse {
    pub id: String,
}

fn project(view: &View<'_>, project: &ScopeProject) -> ProjectResponse {
    let known = project.repositories.iter().filter(|r| view.scope.knows(r));
    ProjectResponse {
        id: project.id.to_string(),
        name: project.name.clone(),
        is_default: project.is_default,
        repositories: u32::try_from(known.count()).unwrap_or(u32::MAX),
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
    Ok(Json(state.with_view(&seat, |view| {
        page.page(view.scope.projects.iter().collect(), |p| project(view, p))
    })))
}

async fn get_project(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ProjectPath>,
) -> Result<Json<ProjectResponse>, ApiError> {
    state
        .with_view(&seat, |view| {
            let mut projects = view.scope.projects.iter();
            let found = projects.find(|p| p.id == path.project_id)?;
            Some(project(view, found))
        })
        .map(Json)
        .ok_or_else(|| ApiError::NotFound("project".into()))
}

async fn create_project(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<CreateProjectRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<CreatedProjectResponse>), ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let id = auth
        .accounts()
        .projects()
        .create(seat.workspace.id, request.name.trim())
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        project = %id,
        "created a project"
    );
    let created = CreatedProjectResponse { id: id.to_string() };
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_project(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ProjectPath>,
    headers: HeaderMap,
    request: Result<Json<UpdateProjectRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    auth.accounts()
        .projects()
        .rename(seat.workspace.id, path.project_id, request.name.trim())
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        project = %path.project_id,
        "renamed a project"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_project(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ProjectPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let deleted = auth
        .accounts()
        .projects()
        .delete(seat.workspace.id, path.project_id)
        .await?;
    if deleted {
        tracing::info!(
            user = %seat.caller.user.id,
            workspace = %seat.workspace.id,
            project = %path.project_id,
            "deleted a project"
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn update_default_project(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<UpdateDefaultProjectRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let project = body(request)?.project_id;
    auth.accounts()
        .projects()
        .make_default(seat.workspace.id, project)
        .await
        .map_err(|error| match error {
            ProjectError::UnknownProject => ApiError::field("projectId", error.to_string()),
            error => error.into(),
        })?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        %project,
        "changed the default project"
    );
    Ok(StatusCode::NO_CONTENT)
}

const ADMINS: &str = "`forbidden` for a member or a viewer, `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";
const TAKEN: &str = "`name-taken`: another project has this name, in any case.";
const UNKNOWN: &str = "The workspace has no such project.";

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/projects",
            get_with(list_projects, |op| {
                read(
                    op.tag(TAG_PROJECTS)
                        .summary("List the projects")
                        .description("The default one first, then by name."),
                )
            })
            .post_with(create_project, |op| {
                let op = op
                    .tag(TAG_PROJECTS)
                    .summary("Create a project")
                    .description("Owners and admins. It holds no repository.")
                    .security_requirement(SCHEME_SESSION)
                    .response::<201, Json<CreatedProjectResponse>>();
                let op = problem::<403>(op, ADMINS);
                let op = problem::<409>(op, TAKEN);
                problem::<422>(
                    op,
                    "`invalid`: no name, or more projects than a workspace has.",
                )
            }),
        )
        .api_route(
            "/projects/{projectId}",
            get_with(get_project, |op| {
                read(op.tag(TAG_PROJECTS).summary("Read a project"))
            })
            .put_with(update_project, |op| {
                let op = op
                    .tag(TAG_PROJECTS)
                    .summary("Rename a project")
                    .description("Owners and admins.")
                    .security_requirement(SCHEME_SESSION)
                    .response::<204, ()>();
                let op = problem::<403>(op, ADMINS);
                let op = problem::<404>(op, UNKNOWN);
                let op = problem::<409>(op, TAKEN);
                problem::<422>(op, "`invalid`: no name.")
            })
            .delete_with(delete_project, |op| {
                let op = op
                    .tag(TAG_PROJECTS)
                    .summary("Delete a project")
                    .description(
                        "Owners and admins. Its repositories in no other project join the default \
                         one. 204 for one gone already.",
                    )
                    .security_requirement(SCHEME_SESSION)
                    .response::<204, ()>();
                let op = problem::<403>(op, ADMINS);
                problem::<409>(
                    op,
                    "`default-project`: it is the default one. `run-in-progress`: a run is in \
                     progress on its repository `detail` names.",
                )
            }),
        )
        .api_route(
            "/default-project",
            put_with(update_default_project, |op| {
                let op = op
                    .tag(TAG_PROJECTS)
                    .summary("Choose the default project")
                    .description(
                        "Owners and admins. The repositories attached from then on join it, and \
                         so do those left in no project.",
                    )
                    .security_requirement(SCHEME_SESSION)
                    .response::<204, ()>();
                let op = problem::<403>(op, ADMINS);
                problem::<422>(op, "`invalid`: a project the workspace does not have.")
            }),
        )
}

#[cfg(test)]
mod tests;
