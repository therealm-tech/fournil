use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use artifact_store_local::LocalArtifactStore;
use domain::config::OperatorConfig;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::AuthMode;
use crate::access::{Gate, Viewer};
use crate::forge::ForgeSnapshot;
use crate::index::{EventIndex, Gained};
use crate::view::View;

/// What every handler reads: the operator's settings, the indexed log, the forges' snapshot
/// and the artifact store.
#[derive(Debug, Clone)]
pub struct AppState(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    config: OperatorConfig,
    auth: AuthMode,
    gate: Gate,
    index: RwLock<EventIndex>,
    forge: RwLock<ForgeSnapshot>,
    artifacts: LocalArtifactStore,
    /// How many events the index holds, for the update streams to wake on.
    events: watch::Sender<usize>,
    stopping: CancellationToken,
}

impl AppState {
    #[must_use]
    pub fn new(
        config: OperatorConfig,
        auth: AuthMode,
        gate: Gate,
        artifacts: LocalArtifactStore,
        stopping: CancellationToken,
    ) -> Self {
        Self(Arc::new(Shared {
            config,
            auth,
            gate,
            index: RwLock::default(),
            forge: RwLock::default(),
            artifacts,
            events: watch::Sender::new(0),
            stopping,
        }))
    }

    #[must_use]
    pub fn config(&self) -> &OperatorConfig {
        &self.0.config
    }

    #[must_use]
    pub fn auth(&self) -> AuthMode {
        self.0.auth
    }

    #[must_use]
    pub fn gate(&self) -> &Gate {
        &self.0.gate
    }

    #[must_use]
    pub fn artifacts(&self) -> &LocalArtifactStore {
        &self.0.artifacts
    }

    pub fn index(&self) -> RwLockReadGuard<'_, EventIndex> {
        self.0.index.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn forge(&self) -> RwLockReadGuard<'_, ForgeSnapshot> {
        self.0.forge.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the index and the forges' snapshot together, as `viewer` may see them. Takes
    /// the index first, then the snapshot, as every reader of both does.
    pub fn with_view<T>(&self, viewer: &Viewer, read: impl FnOnce(&View<'_>) -> T) -> T {
        let index = self.index();
        let forge = self.forge();
        read(&View::new(&self.0.config, &index, &forge, viewer))
    }

    #[must_use]
    pub fn index_lock(&self) -> &RwLock<EventIndex> {
        &self.0.index
    }

    #[must_use]
    pub fn forge_lock(&self) -> &RwLock<ForgeSnapshot> {
        &self.0.forge
    }

    /// Adds what the log gained to the index, and wakes the update streams.
    pub fn ingest(&self, gained: Gained, at: jiff::Timestamp) {
        let count = {
            let mut index = self.0.index.write().unwrap_or_else(PoisonError::into_inner);
            if gained.restarted {
                *index = EventIndex::default();
            }
            if gained.events.is_empty() {
                index.touch(at);
            } else {
                index.extend(gained.events, at);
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
