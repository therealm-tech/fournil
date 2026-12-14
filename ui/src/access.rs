//! Who is asking, and which repositories they may read. Every handler takes a [`Viewer`] and
//! answers only with what it may read; the [`Gate`] chosen by `--auth` turns a request into
//! one.

use std::collections::BTreeSet;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use domain::repo::{ForgeId, RepoRef};

use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer {
    readable: Readable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Readable {
    /// `--auth none`: everything shows.
    Everything,
    /// The forges the caller proved an identity on, and the repositories each lets them read.
    Only {
        forges: BTreeSet<ForgeId>,
        repositories: BTreeSet<RepoRef>,
    },
}

impl Viewer {
    #[must_use]
    pub fn everything() -> Self {
        Self {
            readable: Readable::Everything,
        }
    }

    /// A caller with an identity on each of `forges`, who may read `repositories` there.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "only a gate that checks access on the forge narrows a viewer"
        )
    )]
    #[must_use]
    pub fn only(forges: BTreeSet<ForgeId>, repositories: BTreeSet<RepoRef>) -> Self {
        Self {
            readable: Readable::Only {
                forges,
                repositories,
            },
        }
    }

    #[must_use]
    pub fn can_read(&self, repo: &RepoRef) -> bool {
        match &self.readable {
            Readable::Everything => true,
            Readable::Only { repositories, .. } => repositories.contains(repo),
        }
    }

    /// Whether the repositories of `forge` stay hidden until the caller logs in to it.
    #[must_use]
    pub fn needs_login(&self, forge: &ForgeId) -> bool {
        match &self.readable {
            Readable::Everything => false,
            Readable::Only { forges, .. } => !forges.contains(forge),
        }
    }
}

/// How a request becomes a [`Viewer`].
#[derive(Debug, Clone)]
pub enum Gate {
    /// `--auth none`, on loopback only: every request reads everything.
    Open,
    /// Every request reads as this viewer.
    #[cfg(test)]
    As(Viewer),
}

impl Gate {
    /// # Errors
    ///
    /// [`ApiError::Unauthenticated`] for a request that proves no identity, once a gate asks
    /// for one.
    #[allow(
        clippy::unnecessary_wraps,
        reason = "a gate that reads a session or a forge token refuses a request without one"
    )]
    pub fn viewer(&self, _parts: &Parts) -> Result<Viewer, ApiError> {
        match self {
            Self::Open => Ok(Viewer::everything()),
            #[cfg(test)]
            Self::As(viewer) => Ok(viewer.clone()),
        }
    }
}

impl FromRequestParts<AppState> for Viewer {
    type Rejection = ApiError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> impl Future<Output = Result<Self, ApiError>> + Send {
        std::future::ready(state.gate().viewer(parts))
    }
}

impl aide::OperationInput for Viewer {}
