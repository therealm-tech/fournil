//! Who is asking, and which repositories they may read. Every handler takes a [`Viewer`] and
//! answers only with what it may read; the [`Gate`] chosen by `--auth` turns a request into
//! one.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;
use domain::ports::forge::ForgeAccount;
use domain::repo::{ForgeId, RepoRef};
use jiff::Timestamp;

use crate::auth::{AccessForge, ForgeAuth, SessionId, Site};
use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer {
    readable: Readable,
    /// When what the viewer may read must be asked again.
    until: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Readable {
    /// `--auth none`: everything shows.
    Everything,
    /// The forges the caller proved an identity on, and the repositories each lets them read:
    /// managed ones, and those of a project's context.
    Only {
        forges: BTreeSet<ForgeId>,
        repositories: BTreeSet<RepoRef>,
        /// The forges a person can log in to.
        logins: BTreeSet<ForgeId>,
    },
}

impl Viewer {
    #[must_use]
    pub fn everything() -> Self {
        Self {
            readable: Readable::Everything,
            until: None,
        }
    }

    /// A caller with an identity on each of `forges`, who may read `repositories` there, and
    /// could log in to `logins`.
    #[must_use]
    pub fn only(
        forges: BTreeSet<ForgeId>,
        repositories: BTreeSet<RepoRef>,
        logins: BTreeSet<ForgeId>,
    ) -> Self {
        Self {
            readable: Readable::Only {
                forges,
                repositories,
                logins,
            },
            until: None,
        }
    }

    /// The same viewer, to be asked again at `until`.
    #[must_use]
    pub fn until(self, until: Timestamp) -> Self {
        Self {
            until: Some(until),
            ..self
        }
    }

    /// When what the viewer may read must be asked again: a stream that serves them ends then.
    #[must_use]
    pub fn expires(&self) -> Option<Timestamp> {
        self.until
    }

    #[must_use]
    pub fn can_read(&self, repo: &RepoRef) -> bool {
        match &self.readable {
            Readable::Everything => true,
            Readable::Only { repositories, .. } => repositories.contains(repo),
        }
    }

    /// Whether the caller reads `repo` as a run's manifest names it. GitHub and GitLab both
    /// find a repository by its path whatever its case, so the case is ignored.
    #[must_use]
    pub fn can_read_mirror(&self, repo: &RepoRef) -> bool {
        match &self.readable {
            Readable::Everything => true,
            Readable::Only { repositories, .. } => repositories
                .iter()
                .any(|r| r.forge == repo.forge && r.path.eq_ignore_ascii_case(&repo.path)),
        }
    }

    /// Whether the caller reads everything, operator-wide data included: `--auth none` only.
    #[must_use]
    pub fn reads_everything(&self) -> bool {
        matches!(self.readable, Readable::Everything)
    }

    /// Whether the repositories of `forge` stay hidden until the caller logs in to it: a
    /// forge with an OAuth client the caller has no identity on.
    #[must_use]
    pub fn needs_login(&self, forge: &ForgeId) -> bool {
        match &self.readable {
            Readable::Everything => false,
            Readable::Only { forges, logins, .. } => {
                logins.contains(forge) && !forges.contains(forge)
            }
        }
    }
}

/// How a request becomes a [`Viewer`].
#[derive(Debug, Clone)]
pub enum Gate {
    /// `--auth none`, on loopback only: every request reads everything.
    Open,
    /// `--auth forge`: [`authenticate`] reads who the request proves to be.
    Forge(Arc<Site>),
    /// Every request reads as this viewer.
    #[cfg(test)]
    As(Viewer),
}

/// Who a request proved to be under `--auth forge`, and what they may read.
#[derive(Debug, Clone)]
pub struct Caller {
    pub identities: Vec<ForgeAccount>,
    pub viewer: Viewer,
    /// The session of the request's cookie, which logging out revokes.
    pub session: Option<SessionId>,
    /// The id of the request's API token.
    pub token: Option<uuid::Uuid>,
}

/// Reads the API token or the session cookie of an API request into a [`Caller`].
pub async fn authenticate<F: AccessForge + 'static>(
    State(auth): State<Arc<ForgeAuth<F>>>,
    mut request: Request,
    next: Next,
) -> Response {
    let caller = auth.caller(request.headers(), jiff::Timestamp::now()).await;
    request.extensions_mut().insert(caller);
    next.run(request).await
}

impl FromRequestParts<AppState> for Viewer {
    type Rejection = ApiError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> impl Future<Output = Result<Self, ApiError>> + Send {
        let viewer = match state.gate() {
            Gate::Open => Ok(Self::everything()),
            Gate::Forge(_) => parts
                .extensions
                .get::<Caller>()
                .filter(|c| !c.identities.is_empty())
                .map(|c| c.viewer.clone())
                .ok_or(ApiError::Unauthenticated),
            #[cfg(test)]
            Gate::As(viewer) => Ok(viewer.clone()),
        };
        std::future::ready(viewer)
    }
}

impl aide::OperationInput for Viewer {}

/// The identities a request proved, none at all included.
#[derive(Debug, Clone, Default)]
pub struct Identities(pub Vec<ForgeAccount>);

impl<S: Send + Sync> FromRequestParts<S> for Identities {
    type Rejection = std::convert::Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let identities = parts
            .extensions
            .get::<Caller>()
            .map_or_else(Self::default, |c| Self(c.identities.clone()));
        std::future::ready(Ok(identities))
    }
}

impl aide::OperationInput for Identities {}

/// The session of the request's cookie, if any.
#[derive(Debug, Clone, Default)]
pub struct Session(pub Option<SessionId>);

impl<S: Send + Sync> FromRequestParts<S> for Session {
    type Rejection = std::convert::Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let session = parts
            .extensions
            .get::<Caller>()
            .and_then(|c| c.session.clone());
        std::future::ready(Ok(Self(session)))
    }
}

impl aide::OperationInput for Session {}

/// The id of the request's API token, if it proved one.
#[derive(Debug, Clone, Default)]
pub struct Token(pub Option<uuid::Uuid>);

impl<S: Send + Sync> FromRequestParts<S> for Token {
    type Rejection = std::convert::Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let token = parts.extensions.get::<Caller>().and_then(|c| c.token);
        std::future::ready(Ok(Self(token)))
    }
}

impl aide::OperationInput for Token {}

#[cfg(test)]
mod tests {
    use super::*;

    fn forges(ids: &[&str]) -> BTreeSet<ForgeId> {
        ids.iter().map(|f| ForgeId((*f).to_owned())).collect()
    }

    #[test]
    fn asks_to_log_in_to_a_forge_with_an_oauth_client() {
        let viewer = Viewer::only(
            forges(&["github"]),
            BTreeSet::new(),
            forges(&["github", "corp"]),
        );

        let needed = viewer.needs_login(&ForgeId("corp".into()));

        assert!(needed);
    }

    #[test]
    fn asks_no_login_to_a_forge_without_an_oauth_client() {
        let viewer = Viewer::only(forges(&["github"]), BTreeSet::new(), forges(&["github"]));

        let needed = viewer.needs_login(&ForgeId("corp".into()));

        assert!(!needed);
    }
}
