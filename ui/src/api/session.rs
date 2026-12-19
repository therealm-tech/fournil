use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use domain::config::LoginProviderKind;
use domain::repo::ForgeKind;
use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::accounts::{Identity, InstanceRole, User};
use validator::Validate;

use super::shared::body;
use super::{TAG_SESSION, problem};
use crate::access::{ClientIp, MaybeCaller};
use crate::auth::{LoginError, cookie};
use crate::error::ApiError;
use crate::state::AppState;

/// Who the caller is, and how people sign in to this instance.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionResponse {
    /// Absent for a caller who is not signed in.
    pub user: Option<UserResponse>,
    /// The login providers, in the order of the configuration.
    pub providers: Vec<ProviderResponse>,
    /// The forges of the configuration, which the repositories live on.
    pub forges: Vec<ForgeResponse>,
}

/// A configured forge.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForgeResponse {
    pub id: String,
    pub kind: ForgeKindResponse,
    pub url: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKindResponse {
    Github,
    Gitlab,
}

/// An account.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserResponse {
    pub id: String,
    /// What the account signs in with. Nobody verified it.
    pub email: String,
    pub instance_role: Option<InstanceRoleResponse>,
    pub active: bool,
    /// Whether the account signs in with a password.
    pub has_password: bool,
    /// The provider accounts linked to this one.
    pub identities: Vec<IdentityResponse>,
}

#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InstanceRoleResponse {
    /// The account of the instance's configuration: its email and password come from there.
    SuperAdmin,
    /// Manages the accounts and their invitations.
    Admin,
}

impl From<InstanceRole> for InstanceRoleResponse {
    fn from(role: InstanceRole) -> Self {
        match role {
            InstanceRole::SuperAdmin => Self::SuperAdmin,
            InstanceRole::Admin => Self::Admin,
        }
    }
}

/// A provider account linked to a fournil account, which signs in to it.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IdentityResponse {
    pub id: String,
    pub provider_id: String,
    /// The account's name on the provider when it last signed in, for people to recognize.
    pub handle: String,
}

impl From<Identity> for IdentityResponse {
    fn from(identity: Identity) -> Self {
        Self {
            id: identity.id.to_string(),
            provider_id: identity.provider,
            handle: identity.handle,
        }
    }
}

impl UserResponse {
    #[must_use]
    pub fn new(user: User, identities: Vec<Identity>) -> Self {
        Self {
            id: user.id.to_string(),
            has_password: user.password_hash.is_some(),
            email: user.email,
            instance_role: user.instance_role.map(Into::into),
            active: user.active,
            identities: identities.into_iter().map(Into::into).collect(),
        }
    }
}

/// A login provider of the instance.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderResponse {
    pub id: String,
    pub name: String,
    pub kind: ProviderKindResponse,
    /// Where a form of the UI's own pages posts to start signing in, URL-encoded: `returnTo`, a
    /// path of the UI; `invitation`, a member invitation's secret to join its workspace once
    /// signed in; `link=true`, from a signed-in page, to link the provider account instead.
    pub login_url: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKindResponse {
    Oidc,
    Github,
    Gitlab,
}

#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateSessionRequest {
    #[validate(length(min = 1, max = 320))]
    pub email: String,
    #[validate(length(min = 1, max = 1024))]
    pub password: String,
}

impl std::fmt::Debug for CreateSessionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateSessionRequest")
            .finish_non_exhaustive()
    }
}

async fn session(
    State(state): State<AppState>,
    MaybeCaller(caller): MaybeCaller,
) -> Result<Json<SessionResponse>, ApiError> {
    let auth = state.auth()?;
    let user = match caller {
        Some(caller) => {
            let identities = auth.accounts().identities_of(caller.user.id).await?;
            Some(UserResponse::new(caller.user, identities))
        }
        None => None,
    };
    let providers = auth
        .providers()
        .iter()
        .map(|p| ProviderResponse {
            id: p.id.clone(),
            name: p.name.clone(),
            kind: match p.kind {
                LoginProviderKind::Oidc => ProviderKindResponse::Oidc,
                LoginProviderKind::Github => ProviderKindResponse::Github,
                LoginProviderKind::Gitlab => ProviderKindResponse::Gitlab,
            },
            login_url: auth.site().login_url(&p.id),
        })
        .collect();
    let forges = state
        .config()
        .forges
        .iter()
        .map(|(id, forge)| ForgeResponse {
            id: id.0.clone(),
            kind: match forge.kind() {
                ForgeKind::Github => ForgeKindResponse::Github,
                ForgeKind::Gitlab => ForgeKindResponse::Gitlab,
            },
            url: forge.web_url().to_owned(),
        })
        .collect();
    Ok(Json(SessionResponse {
        user,
        providers,
        forges,
    }))
}

/// Signs in with an email and a password, from a page of the UI only: another site cannot sign
/// a browser in to an account of its choosing.
async fn log_in(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    request: Result<Json<CreateSessionRequest>, JsonRejection>,
) -> Result<(StatusCode, HeaderMap), ApiError> {
    let auth = state.auth()?;
    if !auth.site().same_origin(&headers) {
        tracing::info!("refused a login from a page other than the UI's");
        return Err(ApiError::CrossSite);
    }
    let request = body(request)?;
    let now = Timestamp::now();
    let user = auth
        .log_in(request.email.trim(), &request.password, ip, now)
        .await
        .map_err(|error| match error {
            LoginError::Wrong => ApiError::WrongCredentials,
            LoginError::Wait(wait) => ApiError::TooManyAttempts(wait),
            LoginError::Store(error) => error.into(),
        })?;
    let mut set = HeaderMap::new();
    auth.start_session(&mut set, &user, now);
    Ok((StatusCode::NO_CONTENT, set))
}

/// Revokes the session and drops its cookie, unless a page of another site asks:
/// `SameSite=Lax` keeps the cookie off such a request already, and the `Origin` check holds
/// where it does not.
async fn log_out(
    State(state): State<AppState>,
    MaybeCaller(caller): MaybeCaller,
    headers: HeaderMap,
) -> Result<(StatusCode, HeaderMap), ApiError> {
    let auth = state.auth()?;
    if !auth.site().same_site(&headers) {
        tracing::info!("refused a logout from another site");
        return Err(ApiError::CrossSite);
    }
    if let Some(session) = caller.as_ref().and_then(|c| c.session.as_ref()) {
        auth.end_session(session);
    }
    let mut cleared = HeaderMap::new();
    cookie::clear(&mut cleared, auth.site().session_scope());
    tracing::debug!("logged out");
    Ok((StatusCode::NO_CONTENT, cleared))
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new().api_route(
        "/session",
        get_with(session, |op| {
            op.tag(TAG_SESSION)
                .summary("Read the caller's session")
                .description(
                    "Answers for anyone, signed in or not: it lists the login providers and the \
                     forges. A caller with an API token reads the token's account.",
                )
        })
        .post_with(log_in, |op| {
            let op = op
                .tag(TAG_SESSION)
                .summary("Sign in with an email and a password")
                .description(
                    "Sets the session cookie, for eight hours. Taken from a page of the UI \
                     only. After five failures for one email, or twenty from one address, \
                     within fifteen minutes, it answers 429 until the oldest failure is fifteen \
                     minutes old.",
                )
                .response::<204, ()>();
            let op = problem::<401>(
                op,
                "`wrong-credentials`: the email has no account, the password is wrong, or the \
                 account is deactivated.",
            );
            let op = problem::<403>(op, "`cross-site`: a page other than the UI's asked.");
            problem::<429>(op, "`too-many-attempts`, with `Retry-After` in seconds.")
        })
        .delete_with(log_out, |op| {
            let op = op
                .tag(TAG_SESSION)
                .summary("Log out")
                .description("Drops the session cookie and revokes the session.")
                .response::<204, ()>();
            problem::<403>(op, "`cross-site`: a page of another site asked.")
        }),
    )
}
