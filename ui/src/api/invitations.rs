use aide::axum::ApiRouter;
use aide::axum::routing::{delete_with, post_with};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::accounts::Invitation;
use uuid::Uuid;
use validator::Validate;

use super::shared::{Page, PageQuery, Time};
use super::users::LinkResponse;
use super::{ADMIN, TAG_USERS, from_ui, problem};
use crate::access::InstanceAdmin;
use crate::auth::{LINK_LIFETIME, token};
use crate::error::ApiError;
use crate::state::AppState;

/// An invitation not used yet, without its secret.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationResponse {
    pub id: String,
    /// Absent once that account is gone.
    pub creator_id: Option<String>,
    pub created_at: Time,
    pub expires_at: Time,
}

impl From<Invitation> for InvitationResponse {
    fn from(invitation: Invitation) -> Self {
        Self {
            id: invitation.id.to_string(),
            creator_id: invitation.created_by.map(|id| id.to_string()),
            created_at: Time(invitation.created_at),
            expires_at: Time(invitation.expires_at),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationPath {
    pub invitation_id: Uuid,
}

async fn create_invitation(
    State(state): State<AppState>,
    InstanceAdmin(caller): InstanceAdmin,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<LinkResponse>), ApiError> {
    let auth = from_ui(&state, &headers)?;
    let drawn = token::draw("").map_err(|_| ApiError::Unavailable)?;
    let invitation = auth
        .accounts()
        .create_invitation(
            &drawn.digest,
            caller.user.id,
            Timestamp::now() + LINK_LIFETIME,
        )
        .await?;
    tracing::info!(user = %caller.user.id, invitation = %invitation.id, "created an invitation");
    Ok((
        StatusCode::CREATED,
        Json(LinkResponse {
            id: invitation.id.to_string(),
            url: auth
                .site()
                .page(&format!("/invite#{}", drawn.secret.expose())),
            expires_at: Time(invitation.expires_at),
        }),
    ))
}

async fn invitations(
    State(state): State<AppState>,
    InstanceAdmin(_): InstanceAdmin,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<InvitationResponse>>, ApiError> {
    page.validate()?;
    let pending = state
        .auth()?
        .accounts()
        .pending_invitations(Timestamp::now(), page.window())
        .await?;
    Ok(Json(page.answer(pending, InvitationResponse::from)))
}

async fn delete_invitation(
    State(state): State<AppState>,
    InstanceAdmin(caller): InstanceAdmin,
    Path(path): Path<InvitationPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let auth = from_ui(&state, &headers)?;
    auth.accounts()
        .delete_invitation(path.invitation_id)
        .await?;
    tracing::info!(user = %caller.user.id, invitation = %path.invitation_id, "deleted an invitation");
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/invitations",
            post_with(create_invitation, |op| {
                problem::<403>(
                    op.tag(TAG_USERS)
                        .summary("Create an invitation")
                        .description(
                            "A link that creates one local account, once, within a week, while \
                             its creator stays an active admin and keeps their password. The answer shows it once: \
                             fournil keeps only its SHA-256.",
                        )
                        .security_requirement(super::SCHEME_SESSION)
                        .response::<201, Json<LinkResponse>>(),
                    ADMIN,
                )
            })
            .get_with(invitations, |op| {
                problem::<403>(
                    op.tag(TAG_USERS)
                        .summary("List the pending invitations")
                        .description("Those neither used nor expired, oldest first.")
                        .security_requirement(super::SCHEME_SESSION),
                    ADMIN,
                )
            }),
        )
        .api_route(
            "/invitations/{invitationId}",
            delete_with(delete_invitation, |op| {
                problem::<403>(
                    op.tag(TAG_USERS)
                        .summary("Delete an invitation")
                        .description("Its link stops working. 204 for one gone already.")
                        .security_requirement(super::SCHEME_SESSION)
                        .response::<204, ()>(),
                    ADMIN,
                )
            }),
        )
}
