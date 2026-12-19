use aide::axum::ApiRouter;
use aide::axum::routing::{delete_with, patch_with, post_with};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::accounts::{CreateError, InstanceRole, UnlinkError};
use uuid::Uuid;
use validator::{Validate, ValidationError};

use super::session::UserResponse;
use super::shared::{Page, PageQuery, Time, body};
use super::{ADMIN, FROM_UI, TAG_USERS, from_ui, problem};
use crate::access::{Browser, ClientIp, InstanceAdmin};
use crate::auth::{LINK_LIFETIME, LoginError, password, token};
use crate::error::ApiError;
use crate::state::AppState;

/// `password::check`, as the validator of a request's new password.
fn strong(value: &str) -> Result<(), ValidationError> {
    password::check(value)
        .map_err(|weak| ValidationError::new("weak_password").with_message(weak.to_string().into()))
}

/// An account made from an invitation link.
#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateUserRequest {
    /// The secret of the invitation link, after its `#`.
    #[validate(length(min = 1, max = 100))]
    pub invitation: String,
    /// What the account signs in with. Nobody verifies it: fournil sends no mail.
    #[validate(email, length(max = 320))]
    pub email: String,
    /// 12 characters or more.
    #[validate(custom(function = strong))]
    pub password: String,
}

impl std::fmt::Debug for CreateUserRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateUserRequest").finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateUserRequest {
    /// A deactivated account signs in no more: its sessions drop and its API tokens stop
    /// working.
    pub active: Option<bool>,
    /// Whether the account is an instance admin. Only the super admin changes it.
    pub admin: Option<bool>,
}

/// A new password, proven with the account's current one or with a reset link.
#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreatePasswordChangeRequest {
    /// The secret of a reset link, after its `#`, for a person who is not signed in.
    #[validate(length(min = 1, max = 100))]
    pub reset_token: Option<String>,
    /// The signed-in account's password.
    #[validate(length(min = 1, max = 1024))]
    pub current_password: Option<String>,
    /// 12 characters or more.
    #[validate(custom(function = strong))]
    pub password: String,
}

impl std::fmt::Debug for CreatePasswordChangeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreatePasswordChangeRequest")
            .finish_non_exhaustive()
    }
}

/// A link that works once, for a week. Its secret sits after the `#`, which browsers never
/// send, so that it stays out of every server's logs.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LinkResponse {
    pub id: String,
    pub url: String,
    pub expires_at: Time,
}

impl std::fmt::Debug for LinkResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkResponse")
            .field("id", &self.id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserPath {
    pub user_id: Uuid,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IdentityPath {
    pub identity_id: Uuid,
}

/// Makes the account of an invitation and signs its browser in. Taken from a page of the UI
/// only, like every sign-in.
async fn create_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<CreateUserRequest>, JsonRejection>,
) -> Result<(StatusCode, HeaderMap, Json<UserResponse>), ApiError> {
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let digest = token::digest("", &request.invitation).ok_or(ApiError::InvalidLink)?;
    let now = Timestamp::now();
    if !auth.accounts().invitation_pending(&digest, now).await? {
        return Err(ApiError::InvalidLink);
    }
    if auth
        .accounts()
        .user_by_email(request.email.trim())
        .await?
        .is_some()
    {
        return Err(ApiError::EmailTaken);
    }
    let hash = auth.hash(&request.password).await;
    let user = auth
        .accounts()
        .accept_invitation(&digest, request.email.trim(), &hash, now)
        .await
        .map_err(|error| match error {
            CreateError::EmailTaken => ApiError::EmailTaken,
            CreateError::InvalidLink | CreateError::IdentityTaken | CreateError::AccountChanged => {
                ApiError::InvalidLink
            }
            CreateError::Store(error) => error.into(),
        })?;
    tracing::info!(user = %user.id, "created an account from an invitation");
    let mut set = HeaderMap::new();
    auth.start_session(&mut set, &user, now);
    Ok((
        StatusCode::CREATED,
        set,
        Json(UserResponse::new(user, Vec::new())),
    ))
}

async fn users(
    State(state): State<AppState>,
    InstanceAdmin(_): InstanceAdmin,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<UserResponse>>, ApiError> {
    page.validate()?;
    let accounts = state.auth()?.accounts();
    let users = accounts.users(page.window()).await?;
    let mut items = Vec::with_capacity(users.items.len());
    for user in users.items {
        let identities = accounts.identities_of(user.id).await?;
        items.push(UserResponse::new(user, identities));
    }
    let total = users.total;
    Ok(Json(page.answer(
        store_postgres::accounts::Page { items, total },
        |u| u,
    )))
}

/// Deactivates, reactivates, promotes or demotes an account. Nobody changes the super admin,
/// whose role comes from the configuration, nor their own account.
async fn update_user(
    State(state): State<AppState>,
    InstanceAdmin(caller): InstanceAdmin,
    Path(path): Path<UserPath>,
    headers: HeaderMap,
    request: Result<Json<UpdateUserRequest>, JsonRejection>,
) -> Result<Json<UserResponse>, ApiError> {
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let accounts = auth.accounts();
    let target = accounts
        .user(path.user_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("user {}", path.user_id)))?;
    if target.id == caller.user.id
        || target.instance_role == Some(InstanceRole::SuperAdmin)
        || (request.admin.is_some() && !caller.is_super_admin())
    {
        tracing::info!(user = %caller.user.id, target = %target.id, "refused to change an account");
        return Err(ApiError::Forbidden);
    }
    let mut user = target;
    if let Some(admin) = request.admin {
        user = accounts
            .set_admin(user.id, admin)
            .await?
            .ok_or(ApiError::Forbidden)?;
        tracing::info!(user = %caller.user.id, target = %user.id, admin, "changed an account's role");
    }
    if let Some(active) = request.active {
        user = accounts
            .set_active(user.id, active)
            .await?
            .ok_or(ApiError::Forbidden)?;
        tracing::info!(user = %caller.user.id, target = %user.id, active, "changed whether an account is active");
    }
    let identities = accounts.identities_of(user.id).await?;
    Ok(Json(UserResponse::new(user, identities)))
}

/// A link that sets the account's password, voiding the account's earlier ones. The super
/// admin's password comes from the configuration, so it gets none.
async fn create_password_reset(
    State(state): State<AppState>,
    InstanceAdmin(caller): InstanceAdmin,
    Path(path): Path<UserPath>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<LinkResponse>), ApiError> {
    let auth = from_ui(&state, &headers)?;
    let target = auth
        .accounts()
        .user(path.user_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("user {}", path.user_id)))?;
    if target.instance_role == Some(InstanceRole::SuperAdmin) {
        return Err(ApiError::Forbidden);
    }
    let drawn = token::draw("").map_err(|_| ApiError::Unavailable)?;
    let reset = auth
        .accounts()
        .create_password_reset(
            target.id,
            &drawn.digest,
            caller.user.id,
            Timestamp::now() + LINK_LIFETIME,
        )
        .await?;
    tracing::info!(user = %caller.user.id, target = %target.id, reset = %reset.id, "created a reset link");
    Ok((
        StatusCode::CREATED,
        Json(LinkResponse {
            id: reset.id.to_string(),
            url: auth
                .site()
                .page(&format!("/reset#{}", drawn.secret.expose())),
            expires_at: Time(reset.expires_at),
        }),
    ))
}

/// Sets a new password, which drops every session of the account and signs this browser in
/// again. A change keeps the account's API tokens and linked identities; a reset, which
/// recovers an account someone else may hold, takes them away.
async fn create_password_change(
    State(state): State<AppState>,
    caller: crate::access::MaybeCaller,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    request: Result<Json<CreatePasswordChangeRequest>, JsonRejection>,
) -> Result<(StatusCode, HeaderMap), ApiError> {
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let now = Timestamp::now();
    let user = match (&request.reset_token, &request.current_password) {
        (Some(reset), None) => {
            let digest = token::digest("", reset).ok_or(ApiError::InvalidLink)?;
            if !auth.accounts().reset_pending(&digest, now).await? {
                return Err(ApiError::InvalidLink);
            }
            let hash = auth.hash(&request.password).await;
            auth.accounts()
                .redeem_password_reset(&digest, &hash, now)
                .await
                .map_err(|error| match error {
                    CreateError::Store(error) => error.into(),
                    _ => ApiError::InvalidLink,
                })?
        }
        (None, Some(current)) => {
            let caller = match caller.0 {
                Some(caller) if caller.session.is_some() => caller,
                Some(_) => return Err(ApiError::SessionRequired),
                None => return Err(ApiError::Unauthenticated),
            };
            if caller.is_super_admin() {
                return Err(ApiError::Forbidden);
            }
            auth.log_in(&caller.user.email, current, ip, now)
                .await
                .map_err(|error| match error {
                    LoginError::Wrong => ApiError::WrongCredentials,
                    LoginError::Wait(wait) => ApiError::TooManyAttempts(wait),
                    LoginError::Store(error) => error.into(),
                })?;
            let hash = auth.hash(&request.password).await;
            auth.accounts()
                .set_password(caller.user.id, &hash)
                .await?
                .ok_or(ApiError::Unauthenticated)?
        }
        _ => {
            return Err(ApiError::BadRequest(
                "send exactly one of `resetToken` and `currentPassword`".into(),
            ));
        }
    };
    tracing::info!(user = %user.id, epoch = user.session_epoch, "changed a password");
    let mut set = HeaderMap::new();
    auth.start_session(&mut set, &user, now);
    Ok((StatusCode::NO_CONTENT, set))
}

async fn unlink_identity(
    State(state): State<AppState>,
    Browser(caller): Browser,
    Path(path): Path<IdentityPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let auth = from_ui(&state, &headers)?;
    auth.accounts()
        .unlink_identity(caller.user.id, path.identity_id)
        .await
        .map_err(|error| match error {
            UnlinkError::LastMethod => ApiError::LastSignInMethod,
            UnlinkError::Store(error) => error.into(),
        })?;
    tracing::info!(user = %caller.user.id, identity = %path.identity_id, "unlinked an identity");
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .merge(credential_routes())
        .api_route(
            "/users",
            post_with(create_user, |op| {
                let op = op
                    .tag(TAG_USERS)
                    .summary("Create an account from an invitation")
                    .description("Uses the invitation up, and signs the browser in.")
                    .response::<201, Json<UserResponse>>();
                let op = problem::<403>(op, FROM_UI);
                let op = problem::<409>(op, "`email-taken`: the invitation still works.");
                problem::<422>(
                    op,
                    "`invalid-link` for an invitation unknown, used or expired; `invalid` for \
                     an email or a password the rules refuse.",
                )
            })
            .get_with(users, |op| {
                problem::<403>(
                    op.tag(TAG_USERS)
                        .summary("List the accounts")
                        .description("Oldest first.")
                        .security_requirement(super::SCHEME_SESSION),
                    ADMIN,
                )
            }),
        )
        .api_route(
            "/users/{userId}",
            patch_with(update_user, |op| {
                let op = op
                    .tag(TAG_USERS)
                    .summary("Change an account")
                    .description(
                        "Only the fields sent change. Deactivating drops the account's sessions. \
                         Only the super admin changes `admin`; nobody changes the super admin \
                         or their own account.",
                    )
                    .security_requirement(super::SCHEME_SESSION);
                let op = problem::<403>(op, ADMIN);
                problem::<404>(op, "No such account.")
            }),
        )
        .api_route(
            "/users/{userId}/password-resets",
            post_with(create_password_reset, |op| {
                let op = op
                    .tag(TAG_USERS)
                    .summary("Create a reset link")
                    .description(
                        "A link that sets the account's password, once, within a week, while \
                         its creator stays an active admin and keeps their password. It voids the account's earlier \
                         ones, and so does a password change. The answer shows it once: \
                         fournil keeps only its SHA-256.",
                    )
                    .security_requirement(super::SCHEME_SESSION)
                    .response::<201, Json<LinkResponse>>();
                let op = problem::<403>(op, ADMIN);
                problem::<404>(op, "No such account.")
            }),
        )
}

/// What a person does with their own credentials.
fn credential_routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/password-changes",
            post_with(create_password_change, |op| {
                let op = op
                    .tag(TAG_USERS)
                    .summary("Set a new password")
                    .description(
                        "With `resetToken`, for anyone holding a reset link; with \
                         `currentPassword`, for the signed-in account, which the failed-login \
                         limits cover. Drops every session of the account and signs this \
                         browser in again. A change keeps the account's API tokens and linked \
                         identities; a reset takes them away. The super admin's password comes \
                         from the configuration only.",
                    )
                    .response::<204, ()>();
                let op =
                    problem::<400>(op, "Neither or both of `resetToken` and `currentPassword`.");
                let op = problem::<401>(op, "`wrong-credentials`, or no session.");
                let op = problem::<403>(op, FROM_UI);
                let op = problem::<422>(op, "`invalid-link`, or a password the rules refuse.");
                problem::<429>(op, "`too-many-attempts`, with `Retry-After` in seconds.")
            }),
        )
        .api_route(
            "/identities/{identityId}",
            delete_with(unlink_identity, |op| {
                let op = op
                    .tag(TAG_USERS)
                    .summary("Unlink a provider account")
                    .description(
                        "Answers 204 for an identity that is not the caller's or is gone \
                         already, and changes nothing then.",
                    )
                    .security_requirement(super::SCHEME_SESSION)
                    .response::<204, ()>();
                let op = problem::<403>(op, FROM_UI);
                problem::<409>(
                    op,
                    "`last-sign-in-method`: the account has no password and no other identity.",
                )
            }),
        )
}
