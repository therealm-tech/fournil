use aide::axum::ApiRouter;
use aide::axum::routing::{get_with, post_with, put_with};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::workspaces::{JoinError, Member, MemberInvitation, WorkspaceRole};
use uuid::Uuid;
use validator::Validate;

use super::shared::{Page, PageQuery, Time, body};
use super::users::LinkResponse;
use super::workspaces::{WorkspaceResponse, WorkspaceRoleResponse};
use super::{FROM_UI, SCHEME_SESSION, TAG_MEMBERS, from_ui, problem, read};
use crate::access::{Browser, Seat};
use crate::auth::{LINK_LIFETIME, token};
use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemberResponse {
    pub user_id: String,
    pub email: String,
    pub role: WorkspaceRoleResponse,
    pub joined_at: Time,
    /// Whether the account has a password of its own.
    pub password: bool,
    /// The login providers it linked an account of, by their id in the instance settings.
    pub providers: Vec<String>,
}

impl From<Member> for MemberResponse {
    fn from(member: Member) -> Self {
        Self {
            user_id: member.user_id.to_string(),
            email: member.email,
            role: member.role.into(),
            joined_at: Time(member.joined_at),
            password: member.has_password,
            providers: member.providers,
        }
    }
}

/// A link that makes someone a member, without its secret.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemberInvitationResponse {
    pub id: String,
    /// The note its creator gave it; whoever opens the link first joins, whatever their email.
    pub email: String,
    pub role: WorkspaceRoleResponse,
    /// Absent once that account is gone.
    pub creator_id: Option<String>,
    pub created_at: Time,
    pub expires_at: Time,
    pub used_at: Option<Time>,
    /// The account that joined with it.
    pub user_id: Option<String>,
}

impl From<MemberInvitation> for MemberInvitationResponse {
    fn from(invitation: MemberInvitation) -> Self {
        Self {
            id: invitation.id.to_string(),
            email: invitation.email,
            role: invitation.role.into(),
            creator_id: invitation.created_by.map(|id| id.to_string()),
            created_at: Time(invitation.created_at),
            expires_at: Time(invitation.expires_at),
            used_at: invitation.used_at.map(Time),
            user_id: invitation.used_by.map(|id| id.to_string()),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateMemberRequest {
    pub role: WorkspaceRoleResponse,
}

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateMemberInvitationRequest {
    /// A note for whoever makes the link, such as who it is for: fournil sends no mail.
    #[validate(length(min = 1, max = 320))]
    pub email: String,
    pub role: WorkspaceRoleResponse,
}

/// Joins the workspace of a member invitation, as the signed-in account.
#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateMembershipRequest {
    /// The secret of the link, after its `#`.
    #[validate(length(min = 1, max = 100))]
    pub invitation: String,
}

impl std::fmt::Debug for CreateMembershipRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateMembershipRequest")
            .finish_non_exhaustive()
    }
}

/// Reads what joining with a member invitation would make the caller, before they join.
#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateMembershipPreviewRequest {
    /// The secret of the link, after its `#`.
    #[validate(length(min = 1, max = 100))]
    pub invitation: String,
}

impl std::fmt::Debug for CreateMembershipPreviewRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateMembershipPreviewRequest")
            .finish_non_exhaustive()
    }
}

/// The workspace a member invitation joins, and the role it gives.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MembershipPreviewResponse {
    pub workspace_name: String,
    pub role: WorkspaceRoleResponse,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemberPath {
    pub user_id: Uuid,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemberInvitationPath {
    pub invitation_id: Uuid,
}

async fn list_members(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<MemberResponse>>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    page.validate()?;
    let members = state
        .auth()?
        .accounts()
        .workspaces()
        .members(seat.workspace.id, page.window())
        .await?;
    Ok(Json(page.answer(members, MemberResponse::from)))
}

async fn update_member(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<MemberPath>,
    headers: HeaderMap,
    request: Result<Json<UpdateMemberRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let role = WorkspaceRole::from(body(request)?.role);
    auth.accounts()
        .workspaces()
        .set_role(seat.workspace.id, seat.caller.user.id, path.user_id, role)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        member = %path.user_id,
        role = role.as_str(),
        "changed a member's role"
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Takes a member out, or lets the caller leave.
async fn delete_member(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<MemberPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let leaving = path.user_id == seat.caller.user.id;
    seat.may_change(if leaving {
        WorkspaceRole::Viewer
    } else {
        WorkspaceRole::Admin
    })?;
    let auth = from_ui(&state, &headers)?;
    auth.accounts()
        .workspaces()
        .remove_member(seat.workspace.id, seat.caller.user.id, path.user_id)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        member = %path.user_id,
        "removed a member"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn create_invitation(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<CreateMemberInvitationRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<LinkResponse>), ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let role = WorkspaceRole::from(request.role);
    if !seat.role.manages(role) {
        return Err(ApiError::Forbidden);
    }
    let drawn = token::draw("").map_err(|_| ApiError::Unavailable)?;
    let invitation = auth
        .accounts()
        .workspaces()
        .create_invitation(
            seat.workspace.id,
            &drawn.digest,
            request.email.trim(),
            role,
            seat.caller.user.id,
            Timestamp::now() + LINK_LIFETIME,
        )
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        invitation = %invitation.id,
        "created a member invitation"
    );
    Ok((
        StatusCode::CREATED,
        Json(LinkResponse {
            id: invitation.id.to_string(),
            url: auth
                .site()
                .page(&format!("/join#{}", drawn.secret.expose())),
            expires_at: Time(invitation.expires_at),
        }),
    ))
}

async fn list_invitations(
    State(state): State<AppState>,
    seat: Seat,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<MemberInvitationResponse>>, ApiError> {
    seat.require(WorkspaceRole::Admin)?;
    page.validate()?;
    let invitations = state
        .auth()?
        .accounts()
        .workspaces()
        .invitations(seat.workspace.id, Timestamp::now(), page.window())
        .await?;
    Ok(Json(
        page.answer(invitations, MemberInvitationResponse::from),
    ))
}

async fn delete_invitation(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<MemberInvitationPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    auth.accounts()
        .workspaces()
        .delete_invitation(seat.workspace.id, path.invitation_id)
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        invitation = %path.invitation_id,
        "deleted a member invitation"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn create_membership(
    State(state): State<AppState>,
    Browser(caller): Browser,
    headers: HeaderMap,
    request: Result<Json<CreateMembershipRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<WorkspaceResponse>), ApiError> {
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let digest = token::digest("", &request.invitation).ok_or(ApiError::InvalidLink)?;
    let joined = auth
        .accounts()
        .workspaces()
        .join(&digest, caller.user.id, Timestamp::now())
        .await;
    match joined {
        Ok(membership) => {
            tracing::info!(
                user = %caller.user.id,
                workspace = %membership.workspace.id,
                "joined a workspace"
            );
            Ok((StatusCode::CREATED, Json(membership.into())))
        }
        Err(JoinError::AlreadyMember(membership)) => Ok((StatusCode::OK, Json(membership.into()))),
        Err(JoinError::InvalidLink) => Err(ApiError::InvalidLink),
        Err(JoinError::Store(error)) => Err(error.into()),
    }
}

async fn create_membership_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<CreateMembershipPreviewRequest>, JsonRejection>,
) -> Result<Json<MembershipPreviewResponse>, ApiError> {
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let digest = token::digest("", &request.invitation).ok_or(ApiError::InvalidLink)?;
    let preview = auth
        .accounts()
        .workspaces()
        .preview(&digest, Timestamp::now())
        .await?
        .ok_or(ApiError::InvalidLink)?;
    Ok(Json(MembershipPreviewResponse {
        workspace_name: preview.workspace_name,
        role: preview.role.into(),
    }))
}

const MANAGE: &str = "`forbidden` for a role that may not manage this one: admins manage \
                      members and viewers, owners everyone. `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";

pub fn routes() -> ApiRouter<AppState> {
    member_routes().merge(invitation_routes())
}

fn member_routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/workspaces/{workspaceSlug}/members",
            get_with(list_members, |op| {
                read(
                    op.tag(TAG_MEMBERS)
                        .summary("List the members")
                        .description("Owners and admins. In the order they joined."),
                )
            }),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/members/{userId}",
            put_with(update_member, |op| {
                problem::<409>(
                    problem::<403>(
                        op.tag(TAG_MEMBERS)
                            .summary("Change a member's role")
                            .security_requirement(SCHEME_SESSION)
                            .response::<204, ()>(),
                        MANAGE,
                    ),
                    "`last-owner`: the workspace would have no owner left.",
                )
            })
            .delete_with(delete_member, |op| {
                problem::<409>(
                    problem::<403>(
                        op.tag(TAG_MEMBERS)
                            .summary("Remove a member")
                            .description(
                                "The caller's own id leaves the workspace, whatever their \
                                 role. Their sessions and API tokens no longer reach it.",
                            )
                            .security_requirement(SCHEME_SESSION)
                            .response::<204, ()>(),
                        MANAGE,
                    ),
                    "`last-owner`: the workspace would have no owner left.",
                )
            }),
        )
}

fn invitation_routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/workspaces/{workspaceSlug}/invitations",
            post_with(create_invitation, |op| {
                problem::<403>(
                    op.tag(TAG_MEMBERS)
                        .summary("Create a member invitation")
                        .description(
                            "A link that makes the first signed-in account that opens it a \
                             member, once, within a week. It creates no account. The answer \
                             shows it once: fournil keeps only its SHA-256.",
                        )
                        .security_requirement(SCHEME_SESSION)
                        .response::<201, Json<LinkResponse>>(),
                    MANAGE,
                )
            })
            .get_with(list_invitations, |op| {
                read(
                    op.tag(TAG_MEMBERS)
                        .summary("List the member invitations")
                        .description(
                            "Owners and admins. Those not expired, used or not, newest first.",
                        ),
                )
            }),
        )
        .api_route(
            "/workspaces/{workspaceSlug}/invitations/{invitationId}",
            aide::axum::routing::delete_with(delete_invitation, |op| {
                problem::<403>(
                    op.tag(TAG_MEMBERS)
                        .summary("Delete a member invitation")
                        .description("Its link stops working. 204 for one gone or used already.")
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    MANAGE,
                )
            }),
        )
        .api_route(
            "/membership-previews",
            post_with(create_membership_preview, |op| {
                problem::<422>(
                    problem::<403>(
                        op.tag(TAG_MEMBERS)
                            .summary("Preview joining a workspace")
                            .description(
                                "With the secret of a member invitation, signed in or not: the \
                                 name of the workspace it joins and the role it gives, for a \
                                 person to see before they join. It changes nothing. A `POST`, \
                                 so that the secret travels in the body, never in a URL.",
                            )
                            .response::<200, Json<MembershipPreviewResponse>>(),
                        FROM_UI,
                    ),
                    "`invalid-link`: the link is unknown, used or expired, or its creator no \
                     longer grants its role.",
                )
            }),
        )
        .api_route(
            "/memberships",
            post_with(create_membership, |op| {
                problem::<422>(
                    problem::<403>(
                        op.tag(TAG_MEMBERS)
                            .summary("Join a workspace")
                            .description(
                                "With the secret of a member invitation, as the signed-in \
                                 account: 201 with the workspace it joined, or 200 with its \
                                 membership as it stands for an account that is a member \
                                 already, the link then staying unused.",
                            )
                            .security_requirement(SCHEME_SESSION)
                            .response::<201, Json<WorkspaceResponse>>()
                            .response::<200, Json<WorkspaceResponse>>(),
                        FROM_UI,
                    ),
                    "`invalid-link`: the link is unknown, used or expired, or its creator no \
                     longer grants its role.",
                )
            }),
        )
}
