//! Who is asking, as handlers take it: [`authenticate`] reads the request's API token or
//! session cookie once, and the extractors below refuse what the caller may not do. Every
//! signed-in account reads everything the UI shows.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use jiff::Timestamp;
use store_postgres::accounts::{InstanceRole, User};

use crate::auth::{Auth, SessionId};
use crate::error::ApiError;
use crate::state::AppState;

/// Who a request proved to be.
#[derive(Debug, Clone)]
pub struct Caller {
    pub user: User,
    /// The session of the request's cookie, which logging out revokes.
    pub session: Option<SessionId>,
    /// When the caller must be checked again: a stream that serves them ends then.
    pub until: Timestamp,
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
    /// Every request is this caller, or nobody.
    #[cfg(test)]
    As(Option<Caller>),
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

/// What the read handlers answer for: a signed-in account, until it must be checked again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer {
    until: Timestamp,
}

impl Viewer {
    /// When the viewer must be checked again: a stream that serves them ends then.
    #[must_use]
    pub fn expires(&self) -> Timestamp {
        self.until
    }
}

impl FromRequestParts<AppState> for Viewer {
    type Rejection = ApiError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> impl Future<Output = Result<Self, ApiError>> + Send {
        let viewer = caller(parts, state)
            .map(|c| Self { until: c.until })
            .ok_or(ApiError::Unauthenticated);
        std::future::ready(viewer)
    }
}

impl aide::OperationInput for Viewer {}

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
