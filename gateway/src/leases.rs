//! The runs' leases as fournil opens, follows and closes them, for every replica of the gateway.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::ports::gateway::{GatewayAccess, Metered, ModelGateway, ModelLeases, Opening};
use domain::ports::{PortError, PortResult};
use domain::run::{ModelAccess, ModelApi, RunId};
use domain::secret::Secret;
use rand::Rng as _;
use store_postgres::accounts::StoreError;
use store_postgres::credentials::{CredentialError, LeaseBinding, SealingKey};
use store_postgres::leases::{Leases, NewLease, OpenError};
use store_postgres::providers::ProviderKind;
use tokio::sync::{Notify, watch};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::server::{ANTHROPIC_PATH, OPENAI_PATH};
use crate::{DRAIN, PATH, digest};

/// pi takes a key holding this for a Claude subscription's token, and speaks to Anthropic as a
/// subscription does: the token of a run on a subscription carries it.
const SUBSCRIPTION_PREFIX: &str = "sk-ant-oat01-fournil-";
const TOKEN_PREFIX: &str = "fournil-";
/// How often the runs' usage is read when no notification comes, as one may be missed.
const REREAD: Duration = Duration::from_secs(5);
/// How long a failed connection to the notifications waits before the next.
const RELISTEN: Duration = Duration::from_secs(5);
/// The connections a meter's reads share, one of them listening.
const METER_CONNECTIONS: u32 = 6;
/// The connections the leases share.
const CONNECTIONS: u32 = 2;
/// How long the server lets one of their statements run or wait for a row.
const STATEMENT: Duration = Duration::from_secs(10);
/// How often closing a run looks whether its calls under way ended.
const DRAIN_POLL: Duration = Duration::from_millis(200);

/// A token of 256 bits from the operating system's generator, in hex after `prefix`.
fn new_token(prefix: &str) -> Secret {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let mut token = String::with_capacity(prefix.len() + 64);
    token.push_str(prefix);
    for byte in bytes {
        let _ = write!(token, "{byte:02x}");
    }
    Secret::new(token)
}

/// The thinking levels pi reads after a model's name.
const THINKING: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The model as its provider names it: pi reads a thinking level after the last `:`, as in
/// `claude-opus-5-5:high`, and sends the provider what comes before.
fn provider_model(id: &str) -> &str {
    match id.rsplit_once(':') {
        Some((model, level)) if THINKING.contains(&level) => model,
        _ => id,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LeaseError {
    #[error("cannot seal the credential of the run {0} for the gateway")]
    Seal(RunId, #[source] CredentialError),
    #[error("cannot write the prices of the run {0}'s model")]
    Prices(RunId, #[source] serde_json::Error),
    #[error("cannot open the lease of the run {0}")]
    Open(RunId, #[source] OpenError),
}

fn unavailable(error: StoreError) -> PortError {
    PortError::Transient(Box::new(error))
}

/// What a lease says of the provider `access` reaches: its kind, its base URL and its credential.
fn provider(access: &ModelAccess) -> (ProviderKind, Option<String>, Option<Secret>) {
    match access {
        ModelAccess::AnthropicApiKey(key) => {
            (ProviderKind::AnthropicApiKey, None, Some(key.clone()))
        }
        ModelAccess::ClaudeSubscription(token) => {
            (ProviderKind::ClaudeSubscription, None, Some(token.clone()))
        }
        ModelAccess::OpenaiCompatible { base_url, key } => (
            ProviderKind::OpenaiCompatible,
            Some(base_url.trim_end_matches('/').to_owned()),
            key.clone(),
        ),
    }
}

type Followed = Mutex<HashMap<RunId, watch::Sender<Option<Metered>>>>;

/// The runs' leases, as the scheduler opens them, and closes those no runner did. Cloning them
/// shares them.
#[derive(Clone)]
pub struct RunLeases {
    store: Leases,
    /// The gateway's public key: fournil seals the credentials, only the gateway opens them.
    key: SealingKey,
    base_url: String,
}

struct Inner {
    store: Leases,
    drain: Duration,
    /// The runs whose usage is waited for, with what was last read.
    followed: Followed,
    changed: Notify,
}

/// What the gateway counts of each run, as a runner follows it, and closes its run's lease: it
/// opens none, and holds no key. Cloning it shares it.
#[derive(Clone)]
pub struct RunMeter {
    inner: Arc<Inner>,
    _follows: Arc<DropGuard>,
}

impl RunMeter {
    /// What is counted in `store`, read in tasks of its own.
    #[must_use]
    pub fn new(store: &Leases) -> Self {
        Self::draining(store, DRAIN)
    }

    /// The same, closing a run waiting `drain` for its calls under way: for tests.
    #[must_use]
    pub fn draining(store: &Leases, drain: Duration) -> Self {
        let inner = Arc::new(Inner {
            store: store.apart(METER_CONNECTIONS, STATEMENT),
            drain,
            followed: Mutex::default(),
            changed: Notify::new(),
        });
        let stop = CancellationToken::new();
        tokio::spawn({
            let (inner, stop) = (Arc::clone(&inner), stop.clone());
            async move {
                stop.run_until_cancelled(async {
                    tokio::join!(inner.listen(), inner.follow());
                })
                .await
            }
        });
        Self {
            inner,
            _follows: Arc::new(stop.drop_guard()),
        }
    }
}

impl Inner {
    fn lock_followed(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<RunId, watch::Sender<Option<Metered>>>> {
        self.followed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn listen(&self) {
        loop {
            let error = match self.store.changes().await {
                Ok(mut changes) => loop {
                    match changes.next().await {
                        Ok(()) => self.changed.notify_one(),
                        Err(error) => break error,
                    }
                },
                Err(error) => error,
            };
            tracing::warn!(%error, "cannot listen to the runs' usage, reading it every {REREAD:?} meanwhile");
            tokio::time::sleep(RELISTEN).await;
        }
    }

    async fn follow(&self) {
        loop {
            let _ = tokio::time::timeout(REREAD, self.changed.notified()).await;
            let runs: Vec<String> = self
                .lock_followed()
                .keys()
                .map(|run| run.0.clone())
                .collect();
            if runs.is_empty() {
                continue;
            }
            let used: HashMap<_, _> = match self.store.used(&runs).await {
                Ok(used) => used.into_iter().collect(),
                Err(error) => {
                    tracing::warn!(%error, "cannot read what the runs used");
                    continue;
                }
            };
            let mut followed = self.lock_followed();
            for run in runs {
                if let Some(metered) = used.get(&run) {
                    if let Some(sender) = followed.get(&RunId(run)) {
                        sender.send_replace(Some(*metered));
                    }
                } else {
                    // Its lease is gone: whoever waits for its usage then waits forever.
                    followed.remove(&RunId(run));
                }
            }
        }
    }

    /// Waits for the calls of the closed `run` under way, as long as a close may.
    async fn drained(&self, run: &RunId) -> PortResult<()> {
        let deadline = tokio::time::Instant::now() + self.drain;
        while self.store.calls(&run.0).await.map_err(unavailable)? > 0
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(DRAIN_POLL.min(self.drain)).await;
        }
        Ok(())
    }
}

impl RunLeases {
    /// The leases in `store`, for a gateway whose credentials are sealed to `key` and that the
    /// runs reach at `url`.
    #[must_use]
    pub fn new(store: &Leases, key: SealingKey, url: &str) -> Self {
        Self {
            store: store.apart(CONNECTIONS, STATEMENT),
            key,
            base_url: format!("{}{PATH}", url.trim_end_matches('/')),
        }
    }

    async fn open_lease(&self, opening: &Opening) -> Result<GatewayAccess, LeaseError> {
        let run = &opening.run;
        let model = &opening.model;
        let (prefix, path) = match model.access.api() {
            ModelApi::Anthropic => (TOKEN_PREFIX, ANTHROPIC_PATH),
            ModelApi::ClaudeSubscription => (SUBSCRIPTION_PREFIX, ANTHROPIC_PATH),
            ModelApi::Openai => (TOKEN_PREFIX, OPENAI_PATH),
        };
        let token = new_token(prefix);
        let token_digest = digest(token.expose());
        let (kind, base_url, credential) = provider(&model.access);
        let binding = LeaseBinding {
            run: &run.0,
            token: &token_digest,
            kind,
            base_url: base_url.as_deref(),
        };
        let credential = credential
            .map(|credential| self.key.seal_lease(binding, &credential))
            .transpose()
            .map_err(|error| LeaseError::Seal(run.clone(), error))?;
        let prices = model
            .prices
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| LeaseError::Prices(run.clone(), error))?;
        self.store
            .open(NewLease {
                run: &run.0,
                token: &token_digest,
                kind,
                base_url: base_url.as_deref(),
                model: provider_model(&model.id.0),
                prices: prices.as_deref(),
                credential: credential.as_ref(),
                budget: opening.budget,
                day: opening.day,
            })
            .await
            .map_err(|error| LeaseError::Open(run.clone(), error))?;
        tracing::debug!(%run, model = %model.id.0, budget = ?opening.budget, "the run reaches its model");
        Ok(GatewayAccess {
            base_url: format!("{}{path}", self.base_url),
            token,
        })
    }
}

impl ModelLeases for RunLeases {
    async fn open(&self, opening: &Opening) -> PortResult<GatewayAccess> {
        self.open_lease(opening).await.map_err(|error| match error {
            LeaseError::Open(_, OpenError::Store(_)) => PortError::Transient(Box::new(error)),
            _ => PortError::Other(Box::new(error)),
        })
    }

    async fn settle_all_but(&self, active: &[RunId]) -> PortResult<Vec<(RunId, Option<Metered>)>> {
        let active: Vec<String> = active.iter().map(|run| run.0.clone()).collect();
        let settled = self.store.settle_all_but(&active).await;
        Ok(settled
            .map_err(unavailable)?
            .into_iter()
            .map(|(run, metered)| (RunId(run), metered))
            .collect())
    }

    async fn forget(&self, run: &RunId) -> PortResult<()> {
        self.store.delete(&run.0).await.map_err(unavailable)
    }
}

impl ModelGateway for RunMeter {
    async fn used(&self, run: &RunId, known: Metered) -> Metered {
        let mut metered = {
            let mut followed = self.inner.lock_followed();
            let sender = followed.entry(run.clone()).or_insert_with(|| {
                self.inner.changed.notify_one();
                watch::Sender::new(None)
            });
            sender.subscribe()
        };
        let changed = metered
            .wait_for(|metered| metered.is_some_and(|metered| metered != known))
            .await
            .map(|metered| *metered);
        match changed {
            Ok(Some(metered)) => metered,
            _ => std::future::pending().await,
        }
    }

    async fn close(&self, run: &RunId) -> PortResult<Metered> {
        let store = &self.inner.store;
        let unknown = || PortError::NotFound(format!("the run {run} at the model gateway"));
        if !store.mark_closed(&run.0).await.map_err(unavailable)? {
            return Err(unknown());
        }
        self.inner.lock_followed().remove(run);
        self.inner.drained(run).await?;
        let metered = store
            .settle(&run.0)
            .await
            .map_err(unavailable)?
            .ok_or_else(unknown)?;
        tracing::debug!(%run, tokens = metered.usage.tokens.0, cost = ?metered.usage.cost, "the run no longer reaches its model");
        Ok(metered)
    }

    async fn forget(&self, run: &RunId) -> PortResult<()> {
        self.inner.store.delete(&run.0).await.map_err(unavailable)
    }
}
