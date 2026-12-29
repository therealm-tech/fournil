//! Who is asking, as handlers take it: [`authenticate`] reads the request's API token or
//! session cookie once, and the extractors below refuse what the caller may not do. What a
//! signed-in account reads is the workspaces it belongs to, under its role in each: a
//! [`Seat`].

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRequestParts, OriginalUri, RawPathParams, Request, State};
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use domain::repository::Usage;
use jiff::Timestamp;
use store_postgres::accounts::{InstanceRole, User};
use store_postgres::profiles::ModelRole;
use store_postgres::workspaces::{Workspace, WorkspaceRole};

use crate::auth::{Auth, SessionId};
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::{Attached, Budgets, Scope, ScopeProject, Terms};

/// Who a request proved to be.
#[derive(Debug, Clone)]
pub struct Caller {
    pub user: User,
    /// The session of the request's cookie, which logging out revokes.
    pub session: Option<SessionId>,
    /// When the caller must be checked again: a stream that serves them ends then.
    pub until: Timestamp,
    /// The one workspace an API token reads; `None` for a session, which reads every
    /// workspace of its account.
    pub workspace: Option<uuid::Uuid>,
    /// Whether the API token creates tickets there; a session does what its role may.
    pub creates_tickets: bool,
}

impl Caller {
    #[must_use]
    pub fn is_instance_admin(&self) -> bool {
        self.user.instance_role.is_some()
    }

    #[must_use]
    pub fn is_super_admin(&self) -> bool {
        self.user.instance_role == Some(InstanceRole::SuperAdmin)
    }
}

/// How a request becomes a [`Caller`].
#[derive(Debug, Clone)]
pub enum Gate {
    /// [`authenticate`] reads the request's credential against the accounts.
    Accounts(Arc<Auth>),
    /// Every request is this caller, or nobody, seated as an owner in the one workspace
    /// `acme`, which holds every repository of the configuration.
    #[cfg(test)]
    As(Option<Caller>),
    /// Every request is this caller, seated in `acme` with this role.
    #[cfg(test)]
    Seated(Caller, WorkspaceRole),
}

/// The address the request comes from, as [`Auth::client_ip`] reads it.
#[derive(Debug, Clone, Copy)]
pub struct ClientIp(pub Option<IpAddr>);

/// Reads the API token or the session cookie of a request into a [`Caller`], and its client's
/// address. A database that cannot answer fails the request with 503 rather than treat its
/// caller as nobody.
pub async fn authenticate(
    State(auth): State<Arc<Auth>>,
    mut request: Request,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| *addr);
    let ip = auth.client_ip(request.headers(), peer);
    request.extensions_mut().insert(ClientIp(ip));
    match auth.caller(request.headers(), Timestamp::now()).await {
        Ok(Some(caller)) => {
            request.extensions_mut().insert(caller);
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, "cannot read who the request proves to be");
            return ApiError::Unavailable.into_response();
        }
    }
    next.run(request).await
}

fn caller(parts: &Parts, state: &AppState) -> Option<Caller> {
    match state.gate() {
        Gate::Accounts(_) => parts.extensions.get::<Caller>().cloned(),
        #[cfg(test)]
        Gate::As(caller) => caller.clone(),
        #[cfg(test)]
        Gate::Seated(caller, _) => Some(caller.clone()),
    }
}

/// Anyone, signed in or not.
#[derive(Debug, Clone)]
pub struct MaybeCaller(pub Option<Caller>);

impl FromRequestParts<AppState> for MaybeCaller {
    type Rejection = std::convert::Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        std::future::ready(Ok(Self(caller(parts, state))))
    }
}

impl aide::OperationInput for MaybeCaller {}

/// A signed-in account, proven by its browser session or an API token. 401 for nobody.
#[derive(Debug, Clone)]
pub struct Signed(pub Caller);

impl FromRequestParts<AppState> for Signed {
    type Rejection = ApiError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> impl Future<Output = Result<Self, ApiError>> + Send {
        std::future::ready(
            caller(parts, state)
                .map(Self)
                .ok_or(ApiError::Unauthenticated),
        )
    }
}

impl aide::OperationInput for Signed {}

/// A signed-in account proven by its browser session, not an API token: what manages accounts
/// and credentials. 401 for nobody, 403 `session-required` for a token.
#[derive(Debug, Clone)]
pub struct Browser(pub Caller);

impl FromRequestParts<AppState> for Browser {
    type Rejection = ApiError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> impl Future<Output = Result<Self, ApiError>> + Send {
        let browser = match caller(parts, state) {
            Some(caller) if caller.session.is_some() => Ok(Self(caller)),
            Some(_) => Err(ApiError::SessionRequired),
            None => Err(ApiError::Unauthenticated),
        };
        std::future::ready(browser)
    }
}

impl aide::OperationInput for Browser {}

/// The super admin or an instance admin with their browser session; 403 for any other
/// account, and for an API token.
#[derive(Debug, Clone)]
pub struct InstanceAdmin(pub Caller);

impl FromRequestParts<AppState> for InstanceAdmin {
    type Rejection = ApiError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> impl Future<Output = Result<Self, ApiError>> + Send {
        let admin = match caller(parts, state) {
            Some(caller) if caller.session.is_none() => Err(ApiError::SessionRequired),
            Some(caller) if caller.is_instance_admin() => Ok(Self(caller)),
            Some(_) => Err(ApiError::Forbidden),
            None => Err(ApiError::Unauthenticated),
        };
        std::future::ready(admin)
    }
}

impl aide::OperationInput for InstanceAdmin {}

/// The path parameter naming the workspace of every route that reads or changes one.
pub const WORKSPACE_PARAM: &str = "workspaceSlug";

/// A signed-in account in the workspace its route names, with its role there and the
/// repositories that workspace reads. A workspace the account is not a member of answers 404,
/// as one that does not exist; one reached by an earlier slug answers 308 to its current one.
#[derive(Debug, Clone)]
pub struct Seat {
    pub caller: Caller,
    pub workspace: Workspace,
    pub role: WorkspaceRole,
    pub scope: Scope,
    pub budgets: Budgets,
}

impl Seat {
    /// 403 for a role below `role`.
    ///
    /// # Errors
    ///
    /// [`ApiError::Forbidden`].
    pub fn require(&self, role: WorkspaceRole) -> Result<(), ApiError> {
        if self.role.at_least(role) {
            Ok(())
        } else {
            Err(ApiError::Forbidden)
        }
    }

    /// What a change to the workspace takes: `role` at least, and a browser session, since an
    /// API token manages nothing.
    ///
    /// # Errors
    ///
    /// [`ApiError::SessionRequired`] for an API token, [`ApiError::Forbidden`].
    pub fn may_change(&self, role: WorkspaceRole) -> Result<(), ApiError> {
        if self.caller.session.is_none() {
            return Err(ApiError::SessionRequired);
        }
        self.require(role)
    }

    /// When the caller must be checked again: a stream that serves them ends then.
    #[must_use]
    pub fn expires(&self) -> Timestamp {
        self.caller.until
    }

    /// Whether the role reads what agents wrote: transcripts and broker messages.
    #[must_use]
    pub fn reads_agents(&self) -> bool {
        self.role.at_least(WorkspaceRole::Member)
    }

    /// The seat as the database has it now: the caller's role in the same workspace, the
    /// repositories it reads and its budgets, `None` once the caller is no member of it or it is gone.
    ///
    /// # Errors
    ///
    /// [`ApiError::Unavailable`] when the database cannot answer.
    pub async fn again(&self, state: &AppState) -> Result<Option<Self>, ApiError> {
        match state.gate() {
            Gate::Accounts(auth) => {
                let workspaces = auth.accounts().workspaces();
                let Some(workspace) = workspaces.workspace(self.workspace.id).await? else {
                    return Ok(None);
                };
                let Some((role, scope)) =
                    standing(auth.accounts(), workspace.id, self.caller.user.id).await?
                else {
                    return Ok(None);
                };
                let budgets = budgets(auth.accounts(), workspace.id).await?;
                Ok(Some(Self {
                    caller: self.caller.clone(),
                    workspace,
                    role,
                    scope,
                    budgets,
                }))
            }
            #[cfg(test)]
            Gate::As(_) | Gate::Seated(..) => Ok(Some(self.clone())),
        }
    }
}

impl FromRequestParts<AppState> for Seat {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let caller = caller(parts, state).ok_or(ApiError::Unauthenticated)?;
        let params = RawPathParams::from_request_parts(parts, state)
            .await
            .map_err(|_| ApiError::NotFound("workspace".into()))?;
        let slug = params
            .iter()
            .find(|(name, _)| *name == WORKSPACE_PARAM)
            .map(|(_, value)| value.to_owned())
            .ok_or_else(|| ApiError::NotFound("workspace".into()))?;
        let (workspace, role, scope, budgets) = seat(state, &caller, &slug).await?;
        if workspace.slug != slug {
            let uri = parts
                .extensions
                .get::<OriginalUri>()
                .map_or(&parts.uri, |OriginalUri(uri)| uri);
            return Err(ApiError::Moved(moved(uri, &slug, &workspace.slug)));
        }
        Ok(Self {
            caller,
            workspace,
            role,
            scope,
            budgets,
        })
    }
}

/// Documents the path parameter a [`Seat`] reads.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SeatPath {
    /// The workspace's slug. An earlier one answers 308 to the same address under the
    /// current one.
    #[expect(dead_code, reason = "read by the extractor through the raw parameters")]
    workspace_slug: String,
}

impl aide::OperationInput for Seat {
    fn operation_input(
        ctx: &mut aide::generate::GenContext,
        operation: &mut aide::openapi::Operation,
    ) {
        <axum::extract::Path<SeatPath> as aide::OperationInput>::operation_input(ctx, operation);
    }
}

/// The workspace `slug` names, the caller's role there, what it reads and its budgets; 404 for
/// a workspace that does not exist or that the caller is not a member of.
async fn seat(
    state: &AppState,
    caller: &Caller,
    slug: &str,
) -> Result<(Workspace, WorkspaceRole, Scope, Budgets), ApiError> {
    let not_found = || ApiError::NotFound("workspace".into());
    match state.gate() {
        Gate::Accounts(auth) => {
            let workspaces = auth.accounts().workspaces();
            let workspace = workspaces
                .by_slug(slug)
                .await?
                .filter(|w| caller.workspace.is_none_or(|token| token == w.id))
                .ok_or_else(not_found)?;
            let (role, scope) = standing(auth.accounts(), workspace.id, caller.user.id)
                .await?
                .ok_or_else(not_found)?;
            let budgets = budgets(auth.accounts(), workspace.id).await?;
            Ok((workspace, role, scope, budgets))
        }
        #[cfg(test)]
        Gate::As(_) => test_seat(slug, WorkspaceRole::Owner),
        #[cfg(test)]
        Gate::Seated(_, role) => test_seat(slug, *role),
    }
}

/// The role of `user` in the workspace and the repositories it reads, `None` for someone who is
/// not a member.
async fn standing(
    accounts: &store_postgres::accounts::Accounts,
    workspace: uuid::Uuid,
    user: uuid::Uuid,
) -> Result<Option<(WorkspaceRole, Scope)>, ApiError> {
    let workspaces = accounts.workspaces();
    let Some(role) = workspaces.role_of(workspace, user).await? else {
        return Ok(None);
    };
    let mut scope = Scope::of(workspace);
    let projects = accounts.projects().list(workspace).await?;
    scope.projects = projects
        .into_iter()
        .map(|project| ScopeProject {
            id: project.id,
            name: project.name,
            is_default: project.is_default,
            repositories: project.repositories.into_keys().collect(),
        })
        .collect();
    for stay in accounts.repositories().stays(workspace).await? {
        if stay.usage == Usage::Managed {
            scope.add(stay.repo.clone(), stay.attached_at, stay.detached_at);
        }
        if let (None, Some(connection)) = (stay.detached_at, stay.connection_id) {
            scope.attach(
                stay.repo,
                Attached {
                    connection,
                    usage: stay.usage,
                    settings: stay.settings,
                },
            );
        }
    }
    Ok(Some((role, scope)))
}

async fn budgets(
    accounts: &store_postgres::accounts::Accounts,
    workspace: uuid::Uuid,
) -> Result<Budgets, ApiError> {
    let store = accounts.profiles();
    let defaults = store.defaults(workspace).await?;
    let profiles = store
        .profiles(
            workspace,
            store_postgres::accounts::Window {
                limit: i64::MAX,
                offset: 0,
            },
        )
        .await?
        .items;
    Ok(Budgets {
        default_models: defaults
            .as_ref()
            .is_some_and(|d| d.settings.models.len() == ModelRole::ALL.len()),
        defaults: defaults.map(terms),
        profiles: profiles
            .into_iter()
            .filter_map(|p| Some((p.name.clone()?, terms(p))))
            .collect(),
    })
}

fn terms(profile: store_postgres::profiles::Profile) -> Terms {
    Terms {
        attempts: profile.settings.attempts,
        budget: profile.budget,
    }
}

/// The budgets of the test seats: the defaults, and the profile `fast`.
#[cfg(test)]
fn test_budgets() -> Budgets {
    let terms = |attempts: u32, per_ticket: f64| Terms {
        attempts: attempts.try_into().expect("an attempt at least"),
        budget: Some(domain::budget::Budget {
            id: uuid::Uuid::from_u128(attempts.into()),
            name: format!("budget-{attempts}"),
            per_ticket: Some(domain::run::Usd(per_ticket)),
            daily: None,
        }),
    };
    Budgets {
        defaults: Some(terms(3, 10.0)),
        default_models: true,
        profiles: [("fast".to_owned(), terms(1, 2.0))].into(),
    }
}

#[cfg(test)]
fn test_seat(
    slug: &str,
    role: WorkspaceRole,
) -> Result<(Workspace, WorkspaceRole, Scope, Budgets), ApiError> {
    if slug != "acme" {
        return Err(ApiError::NotFound("workspace".into()));
    }
    let workspace = Workspace {
        id: uuid::Uuid::nil(),
        slug: "acme".into(),
        name: "Acme".into(),
        created_by: None,
        created_at: Timestamp::UNIX_EPOCH,
    };
    Ok((workspace, role, crate::testing::scope(), test_budgets()))
}

/// `uri` with the workspace's earlier slug replaced by its current one.
fn moved(uri: &axum::http::Uri, from: &str, to: &str) -> String {
    let path = uri.path();
    let needle = format!("/workspaces/{from}");
    let path = match path.find(&needle) {
        Some(at)
            if path[at + needle.len()..].is_empty()
                || path[at + needle.len()..].starts_with('/') =>
        {
            format!(
                "{}/workspaces/{to}{}",
                &path[..at],
                &path[at + needle.len()..]
            )
        }
        _ => path.to_owned(),
    };
    match uri.query() {
        Some(query) => format!("{path}?{query}"),
        None => path,
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let ip = parts
            .extensions
            .get::<Self>()
            .copied()
            .unwrap_or(Self(None));
        std::future::ready(Ok(ip))
    }
}

impl aide::OperationInput for ClientIp {}
