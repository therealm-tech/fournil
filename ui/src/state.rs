use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard};

use artifact_store_local::LocalArtifactStore;
use domain::config::OperatorConfig;
use domain::ports::artifacts::ArtifactStore as _;
use domain::repo::RepoRef;
use domain::run::{Manifest, RunId};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::AuthMode;
use crate::access::{Gate, Viewer};
use crate::forge::ForgeSnapshot;
use crate::index::{EventIndex, Gained};
use crate::view::View;

/// How long a run whose mirrors could not be told is not asked of the artifact store again.
const UNTOLD_LIFETIME: jiff::SignedDuration = jiff::SignedDuration::from_secs(30);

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
    /// The repositories each run's agent could read, from the manifests read so far.
    mirrors: RwLock<HashMap<String, Vec<RepoRef>>>,
    /// The runs whose mirrors could not be told, and until when they are not asked again.
    untold: Mutex<HashMap<String, jiff::Timestamp>>,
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
            mirrors: RwLock::default(),
            untold: Mutex::default(),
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

    /// Reads the mirrors of those of `runs` not known yet, as [`Self::work_mirrors`] finds
    /// them. A run they cannot be told of shows no work, and is not asked again for
    /// [`UNTOLD_LIFETIME`], so that a missing manifest is not read by every request.
    pub async fn learn_mirrors(
        &self,
        runs: impl IntoIterator<Item = String>,
        now: jiff::Timestamp,
    ) {
        let unknown: BTreeSet<String> = {
            let known = self
                .0
                .mirrors
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            let mut untold = self.0.untold.lock().unwrap_or_else(PoisonError::into_inner);
            untold.retain(|_, until| *until > now);
            runs.into_iter()
                .filter(|r| !known.contains_key(r) && !untold.contains_key(r))
                .collect()
        };
        for run in unknown {
            match self.work_mirrors(&run).await {
                Some(mirrors) => {
                    self.0
                        .mirrors
                        .write()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(run, mirrors);
                }
                None => {
                    self.0
                        .untold
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(run, now + UNTOLD_LIFETIME);
                }
            }
        }
    }

    /// Every repository the work of `run` may quote: those its manifest lists and, when it
    /// resumed a session, those of the earlier runs of its ticket that carried the session,
    /// since it starts from their engine state, the sessions they resumed in turn included.
    /// The earlier runs are those of the ticket's manifests, as the runner seeds from them,
    /// and what each resumed is the index's. `None` when the index does not know the run, its
    /// manifests cannot be read, or an earlier run the index knows has no manifest: it may
    /// have carried the session.
    async fn work_mirrors(&self, run: &str) -> Option<Vec<RepoRef>> {
        let resumed = self.index().run(run)?.resumed_session.clone();
        let own = self.manifest(run).await?;
        let mut mirrors: BTreeSet<RepoRef> = own.mirrors.iter().map(|m| m.repo.clone()).collect();
        let Some(resumed) = resumed else {
            return Some(mirrors.into_iter().collect());
        };
        let manifests = match self.0.artifacts.manifests(&own.ticket).await {
            Ok(manifests) => manifests,
            Err(error) => {
                tracing::warn!(run, %error, "cannot read the manifests of a resumed run's ticket");
                return None;
            }
        };
        let before = |at: jiff::Timestamp, id: &str| (at, id) < (own.started_at, run);
        let previous: Vec<_> = manifests
            .into_iter()
            .filter(|m| before(m.started_at, &m.run.0))
            .collect();
        let previous: Vec<_> = {
            let index = self.index();
            let without_manifest = index
                .ticket(&own.ticket)
                .into_iter()
                .flat_map(|h| &h.runs)
                .filter_map(|id| index.run(id))
                .find(|r| before(r.started_at, &r.id) && !previous.iter().any(|m| m.run.0 == r.id));
            if let Some(earlier) = without_manifest {
                tracing::debug!(
                    run,
                    earlier = earlier.id,
                    "an earlier run of a resumed run has no manifest"
                );
                return None;
            }
            previous
                .into_iter()
                .map(|m| {
                    let resumed = index.run(&m.run.0).and_then(|r| r.resumed_session.clone());
                    (m, resumed)
                })
                .collect()
        };
        let mut sessions = BTreeSet::from([resumed]);
        let mut carriers = BTreeSet::new();
        loop {
            let known = sessions.len();
            for (manifest, resumed) in &previous {
                if manifest
                    .session
                    .as_ref()
                    .is_some_and(|s| sessions.contains(&s.0))
                    && carriers.insert(manifest.run.0.clone())
                {
                    mirrors.extend(manifest.mirrors.iter().map(|m| m.repo.clone()));
                    sessions.extend(resumed.clone());
                }
            }
            if sessions.len() == known {
                break;
            }
        }
        let carried: BTreeSet<&str> = previous
            .iter()
            .filter(|(m, _)| carriers.contains(&m.run.0))
            .filter_map(|(m, _)| m.session.as_ref().map(|s| s.0.as_str()))
            .collect();
        if sessions.iter().all(|s| carried.contains(s.as_str())) {
            Some(mirrors.into_iter().collect())
        } else {
            tracing::debug!(run, "no earlier run carries the session the run resumed");
            None
        }
    }

    /// Reads the mirrors of the runs that posted a message, for a viewer who does not read
    /// everything to be shown only the messages of the runs whose work they may see.
    pub async fn learn_mirrors_of_messages(&self, viewer: &Viewer) {
        if viewer.reads_everything() {
            return;
        }
        let runs: Vec<String> = self
            .index()
            .messages()
            .filter_map(|m| m.run_id.clone())
            .collect();
        self.learn_mirrors(runs, jiff::Timestamp::now()).await;
    }

    pub fn index(&self) -> RwLockReadGuard<'_, EventIndex> {
        self.0.index.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn forge(&self) -> RwLockReadGuard<'_, ForgeSnapshot> {
        self.0.forge.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the index, the forges' snapshot and the runs' mirrors together, as `viewer` may
    /// see them. Takes them in that order, as every reader of several does.
    pub fn with_view<T>(&self, viewer: &Viewer, read: impl FnOnce(&View<'_>) -> T) -> T {
        let index = self.index();
        let forge = self.forge();
        let mirrors = self
            .0
            .mirrors
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        read(&View::new(&self.0.config, &index, &forge, &mirrors, viewer))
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
