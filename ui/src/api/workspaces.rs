use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::workspaces::{Membership, Workspace, WorkspaceRole};
use validator::{Validate, ValidationError};

use super::repositories::globs;
use super::shared::{Time, body};
use super::{FROM_UI, SCHEME_SESSION, TAG_WORKSPACES, from_ui, problem, read};
use crate::access::{Browser, Seat, Signed};
use crate::error::ApiError;
use crate::state::AppState;

/// The roles of a workspace, from the most to the least power.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceRoleResponse {
    /// Everything, managing admins and owners and deleting the workspace included.
    Owner,
    /// The settings, and members and viewers.
    Admin,
    /// The board, the tickets and the runs, transcripts and broker messages included.
    Member,
    /// The board, the tickets, costs and history, without what agents wrote.
    Viewer,
}

impl From<WorkspaceRole> for WorkspaceRoleResponse {
    fn from(role: WorkspaceRole) -> Self {
        match role {
            WorkspaceRole::Owner => Self::Owner,
            WorkspaceRole::Admin => Self::Admin,
            WorkspaceRole::Member => Self::Member,
            WorkspaceRole::Viewer => Self::Viewer,
        }
    }
}

impl From<WorkspaceRoleResponse> for WorkspaceRole {
    fn from(role: WorkspaceRoleResponse) -> Self {
        match role {
            WorkspaceRoleResponse::Owner => Self::Owner,
            WorkspaceRoleResponse::Admin => Self::Admin,
            WorkspaceRoleResponse::Member => Self::Member,
            WorkspaceRoleResponse::Viewer => Self::Viewer,
        }
    }
}

/// A workspace, as one of its members sees it.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceResponse {
    pub id: String,
    /// In URLs, the API's included. A workspace renamed answers its earlier slugs with a
    /// redirect to the current one.
    pub slug: String,
    pub name: String,
    /// The caller's role.
    pub role: WorkspaceRoleResponse,
    pub created_at: Time,
}

impl WorkspaceResponse {
    fn new(workspace: Workspace, role: WorkspaceRole) -> Self {
        Self {
            id: workspace.id.to_string(),
            slug: workspace.slug,
            name: workspace.name,
            role: role.into(),
            created_at: Time(workspace.created_at),
        }
    }
}

impl From<Membership> for WorkspaceResponse {
    fn from(membership: Membership) -> Self {
        Self::new(membership.workspace, membership.role)
    }
}

/// A slug: lowercase letters, digits and inner hyphens, 1 to 40 characters.
pub fn slug(value: &str) -> Result<(), ValidationError> {
    let shaped = (1..=40).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !value.starts_with('-')
        && !value.ends_with('-');
    if shaped {
        Ok(())
    } else {
        Err(ValidationError::new("slug")
            .with_message("lowercase letters, digits and inner hyphens, 1 to 40".into()))
    }
}

pub(super) fn named(value: &str) -> Result<(), ValidationError> {
    if value.trim().is_empty() {
        Err(ValidationError::new("blank").with_message("a name is needed".into()))
    } else {
        Ok(())
    }
}

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateWorkspaceRequest {
    /// Lowercase letters, digits and inner hyphens, 1 to 40 characters, unique on the
    /// instance; it can change later.
    #[validate(custom(function = slug))]
    pub slug: String,
    #[validate(length(max = 80), custom(function = named))]
    pub name: String,
}

/// The name and the slug of a workspace, both replaced.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateWorkspaceRequest {
    /// The earlier slug keeps redirecting to the workspace, and no other workspace may take
    /// it.
    #[validate(custom(function = slug))]
    pub slug: String,
    #[validate(length(max = 80), custom(function = named))]
    pub name: String,
}

async fn list_workspaces(
    State(state): State<AppState>,
    Signed(caller): Signed,
) -> Result<Json<Vec<WorkspaceResponse>>, ApiError> {
    let memberships = state
        .auth()?
        .accounts()
        .workspaces()
        .workspaces_of(caller.user.id)
        .await?;
    Ok(Json(
        memberships
            .into_iter()
            .filter(|m| caller.workspace.is_none_or(|token| token == m.workspace.id))
            .map(Into::into)
            .collect(),
    ))
}

async fn create_workspace(
    State(state): State<AppState>,
    Browser(caller): Browser,
    headers: HeaderMap,
    request: Result<Json<CreateWorkspaceRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<WorkspaceResponse>), ApiError> {
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let workspace = auth
        .accounts()
        .workspaces()
        .create(
            &request.slug,
            request.name.trim(),
            caller.user.id,
            &state.config().sensitive_paths,
        )
        .await?;
    tracing::info!(user = %caller.user.id, workspace = %workspace.id, "created a workspace");
    Ok((
        StatusCode::CREATED,
        Json(WorkspaceResponse::new(workspace, WorkspaceRole::Owner)),
    ))
}

async fn get_workspace(seat: Seat) -> Json<WorkspaceResponse> {
    Json(WorkspaceResponse::new(seat.workspace, seat.role))
}

async fn update_workspace(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<UpdateWorkspaceRequest>, JsonRejection>,
) -> Result<Json<WorkspaceResponse>, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let workspace = auth
        .accounts()
        .workspaces()
        .rename(seat.workspace.id, &request.slug, request.name.trim())
        .await?
        .ok_or_else(|| ApiError::NotFound("workspace".into()))?;
    tracing::info!(user = %seat.caller.user.id, workspace = %workspace.id, "renamed a workspace");
    Ok(Json(WorkspaceResponse::new(workspace, seat.role)))
}

async fn delete_workspace(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Owner)?;
    let auth = from_ui(&state, &headers)?;
    let now = auth.accounts().repositories().now().await?;
    auth.accounts()
        .workspaces()
        .delete(seat.workspace.id, now)
        .await?;
    tracing::info!(user = %seat.caller.user.id, workspace = %seat.workspace.id, "deleted a workspace");
    Ok(StatusCode::NO_CONTENT)
}

/// The globs whose change keeps auto-merge off in every repository of the workspace, unless the
/// repository allows it.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SensitivePathsResponse {
    pub paths: Vec<String>,
    /// Those a new workspace of the instance starts with, for comparison.
    pub instance_paths: Vec<String>,
}

/// The whole list, which may be empty.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateSensitivePathsRequest {
    /// `**` stands for any number of directories, `*` for any part of a name.
    #[validate(length(max = 100), custom(function = globs))]
    pub paths: Vec<String>,
}

async fn get_sensitive_paths(
    State(state): State<AppState>,
    seat: Seat,
) -> Result<Json<SensitivePathsResponse>, ApiError> {
    let workspaces = state.auth()?.accounts().workspaces();
    let paths = workspaces
        .sensitive_paths(seat.workspace.id)
        .await?
        .ok_or_else(|| ApiError::NotFound("workspace".into()))?;
    Ok(Json(SensitivePathsResponse {
        paths,
        instance_paths: state.config().sensitive_paths.clone(),
    }))
}

async fn update_sensitive_paths(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<UpdateSensitivePathsRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let workspaces = auth.accounts().workspaces();
    if !workspaces
        .set_sensitive_paths(seat.workspace.id, &request.paths)
        .await?
    {
        return Err(ApiError::NotFound("workspace".into()));
    }
    tracing::info!(user = %seat.caller.user.id, workspace = %seat.workspace.id, paths = ?request.paths, "changed the sensitive paths");
    Ok(StatusCode::NO_CONTENT)
}

const CHANGE: &str = "`forbidden` for a role below the operation's, `session-required` for an \
                      API token, `cross-site` for any page but the UI's own.";

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/workspaces/{workspaceSlug}/sensitive-paths",
            get_with(get_sensitive_paths, |op| {
                read(
                    op.tag(TAG_WORKSPACES)
                        .summary("Read a workspace's sensitive paths"),
                )
            })
            .put_with(update_sensitive_paths, |op| {
                problem::<403>(
                    op.tag(TAG_WORKSPACES)
                        .summary("Replace a workspace's sensitive paths")
                        .description("Owners and admins. The next pass over the tickets follows.")
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    CHANGE,
                )
            }),
        )
        .api_route(
            "/workspaces",
            get_with(list_workspaces, |op| {
                read(
                    op.tag(TAG_WORKSPACES)
                        .summary("List the caller's workspaces")
                        .description(
                            "Every workspace the caller is a member of, by name, with their role \
                         there; for an API token, its own.",
                        ),
                )
            })
            .post_with(create_workspace, |op| {
                problem::<409>(
                    problem::<403>(
                        op.tag(TAG_WORKSPACES)
                            .summary("Create a workspace")
                            .description("The caller becomes its one owner.")
                            .security_requirement(SCHEME_SESSION)
                            .response::<201, Json<WorkspaceResponse>>(),
                        FROM_UI,
                    ),
                    "`slug-taken`: another workspace has, or had, this slug.",
                )
            }),
        )
        .api_route(
            "/workspaces/{workspaceSlug}",
            get_with(get_workspace, |op| {
                read(op.tag(TAG_WORKSPACES).summary("Read a workspace"))
            })
            .put_with(update_workspace, |op| {
                problem::<409>(
                    problem::<403>(
                        op.tag(TAG_WORKSPACES)
                            .summary("Rename a workspace")
                            .description(
                                "Owners and admins. Its earlier slug keeps redirecting to it.",
                            )
                            .security_requirement(SCHEME_SESSION),
                        CHANGE,
                    ),
                    "`slug-taken`: another workspace has, or had, this slug.",
                )
            })
            .delete_with(delete_workspace, |op| {
                problem::<403>(
                    op.tag(TAG_WORKSPACES)
                        .summary("Delete a workspace")
                        .description(
                            "Owners only. Its members lose access at once, and its repositories \
                             can go to another workspace.",
                        )
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    CHANGE,
                )
            }),
        )
}

#[cfg(test)]
pub(crate) mod tests;
