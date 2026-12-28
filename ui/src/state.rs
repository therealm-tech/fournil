use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use domain::config::OperatorConfig;
use domain::ports::artifacts::ArtifactStore as _;
use domain::run::{Manifest, RunId};
use store_postgres::artifacts::PgArtifactStore;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::access::Gate;
use crate::access::Seat;
use crate::auth::Auth;
use crate::auth::limiter::ProviderChecks;
use crate::error::ApiError;
use crate::forge::ForgeSnapshot;
use crate::index::{EventIndex, LoggedEvent};
use crate::models::Models;
use crate::view::View;

/// What every handler reads: the operator's settings, the indexed log, the forges' snapshot,
/// the artifact store and the model providers' runtime.
#[derive(Debug, Clone)]
pub struct AppState(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    config: OperatorConfig,
    gate: Gate,
    index: RwLock<EventIndex>,
    forge: RwLock<ForgeSnapshot>,
    artifacts: PgArtifactStore,
    models: Models,
    /// How many events the index holds, for the update streams to wake on.
    events: watch::Sender<usize>,
    stopping: CancellationToken,
}

impl AppState {
    #[must_use]
    pub fn new(
        config: OperatorConfig,
        gate: Gate,
        artifacts: PgArtifactStore,
        models: Models,
        stopping: CancellationToken,
    ) -> Self {
        Self(Arc::new(Shared {
            config,
            gate,
            index: RwLock::default(),
            forge: RwLock::default(),
            artifacts,
            models,
            events: watch::Sender::new(0),
            stopping,
        }))
    }

    #[must_use]
    pub fn config(&self) -> &OperatorConfig {
        &self.0.config
    }

    #[must_use]
    pub fn gate(&self) -> &Gate {
        &self.0.gate
    }

    /// The accounts, which a test's fixed caller has none of.
    ///
    /// # Errors
    ///
    /// [`ApiError::Unavailable`] behind such a gate.
    #[cfg_attr(
        not(test),
        expect(
            clippy::unnecessary_wraps,
            reason = "only a test's gate lacks the accounts, and the handlers answer it like any error"
        )
    )]
    pub fn auth(&self) -> Result<&Arc<Auth>, ApiError> {
        match &self.0.gate {
            Gate::Accounts(auth) => Ok(auth),
            #[cfg(test)]
            Gate::As(_) | Gate::Seated(..) => Err(ApiError::Unavailable),
        }
    }

    /// How often credentials are checked, counted beside the accounts.
    ///
    /// # Errors
    ///
    /// As [`AppState::auth`].
    pub fn checks(&self) -> Result<ProviderChecks, ApiError> {
        Ok(ProviderChecks::new(self.auth()?.accounts().limits()))
    }

    #[must_use]
    pub fn models(&self) -> &Models {
        &self.0.models
    }

    #[must_use]
    pub fn artifacts(&self) -> &PgArtifactStore {
        &self.0.artifacts
    }

    /// The run's manifest, for what only the artifact store holds: its session, its mirrors.
    pub async fn manifest(&self, run: &str) -> Option<Manifest> {
        match self.0.artifacts.manifest(&RunId(run.to_owned())).await {
            Ok(manifest) => manifest,
            Err(error) => {
                tracing::warn!(run, %error, "cannot read the run's manifest");
                None
            }
        }
    }

    pub fn index(&self) -> RwLockReadGuard<'_, EventIndex> {
        self.0.index.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn forge(&self) -> RwLockReadGuard<'_, ForgeSnapshot> {
        self.0.forge.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the index and the forges' snapshot together, in that order, as every reader of
    /// both does, as `seat` reads them.
    pub fn with_view<T>(&self, seat: &Seat, read: impl FnOnce(&View<'_>) -> T) -> T {
        let index = self.index();
        let forge = self.forge();
        let mut view = View::new(&self.0.config, &index, &forge, &seat.scope, &seat.budgets);
        view.reads_agents = seat.reads_agents();
        read(&view)
    }

    /// Puts `snapshot` in place of what the forges said before.
    pub fn observe(&self, snapshot: ForgeSnapshot) {
        *self.0.forge.write().unwrap_or_else(PoisonError::into_inner) = snapshot;
    }

    #[cfg(test)]
    #[must_use]
    pub fn forge_lock(&self) -> &RwLock<ForgeSnapshot> {
        &self.0.forge
    }

    /// Adds what the log gained to the index, and wakes the update streams.
    pub fn ingest(&self, gained: Vec<LoggedEvent>, at: jiff::Timestamp) {
        let count = {
            let mut index = self.0.index.write().unwrap_or_else(PoisonError::into_inner);
            if gained.is_empty() {
                index.touch(at);
            } else {
                index.extend(gained, at);
            }
            index.events().len()
        };
        self.0.events.send_if_modified(|current| {
            let changed = *current != count;
            *current = count;
            changed
        });
    }

    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<usize> {
        self.0.events.subscribe()
    }

    #[must_use]
    pub fn stopping(&self) -> &CancellationToken {
        &self.0.stopping
    }
}
