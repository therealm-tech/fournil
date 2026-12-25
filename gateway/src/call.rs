//! One call under way: what it reserved and used, written to its run's lease.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use domain::budget::{Tokens, Usage};
use domain::run::{ModelApi, Prices, Usd};
use domain::secret::Secret;
use store_postgres::accounts::StoreError;
use store_postgres::credentials::{CredentialError, LeaseBinding};
use store_postgres::leases::{Begun, Lease, Reserved, Standing, TokenDigest, within};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{Gateway, MAX_CALLS, api, digest};

/// How long ending a call waits before each new try. Past them the call is no longer renewed,
/// and is billed what it still reserves.
const END_RETRIES: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// How long the database may take to let a call in, its wait for a connection included.
const ADMISSION: Duration = Duration::from_secs(5);
/// How long a token is known after its last call.
const KNOWN: Duration = Duration::from_hours(1);
/// How long it may take to bill one.
const BILLING: Duration = Duration::from_secs(10);

/// What the calls one token makes through this replica share.
pub(crate) struct Run {
    /// How many [`Slot`]s refer to this, changed with the map locked alone.
    users: AtomicUsize,
    slots: Arc<Semaphore>,
    /// Their changes wait for the same row: taken in turn here, they hold one connection rather
    /// than all of them.
    turn: Mutex<()>,
}

/// The place of one call among those of its token, taken before the database is asked anything.
struct Slot {
    gateway: Gateway,
    token: TokenDigest,
    run: Arc<Run>,
    _permit: OwnedSemaphorePermit,
}

impl Slot {
    /// `None` when the token's calls through this replica alone are already the most a run may
    /// have.
    fn take(gateway: &Gateway, token: TokenDigest) -> Option<Self> {
        let mut runs = gateway.lock_runs();
        let run = runs.entry(token).or_insert_with(|| {
            Arc::new(Run {
                users: AtomicUsize::new(0),
                slots: Arc::new(Semaphore::new(MAX_CALLS.unsigned_abs() as usize)),
                turn: Mutex::new(()),
            })
        });
        let permit = Arc::clone(&run.slots).try_acquire_owned().ok()?;
        run.users.fetch_add(1, Ordering::Relaxed);
        Some(Self {
            gateway: gateway.clone(),
            token,
            run: Arc::clone(run),
            _permit: permit,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut runs = self.gateway.lock_runs();
        if self.run.users.fetch_sub(1, Ordering::Relaxed) == 1 {
            runs.remove(&self.token);
        }
    }
}

/// Why a call is not let in.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CallRefusal {
    #[error("no open run has this token")]
    Unknown,
    #[error("too many calls under way")]
    TooMany,
    #[error("the model's prices do not read")]
    Prices(#[source] serde_json::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// One call under way, counted in its run's lease until [`Call::end`]. One dropped before ends
/// too: billed what it reserved once it was sent, nothing otherwise.
pub(crate) struct Call {
    gateway: Gateway,
    slot: Arc<Slot>,
    id: Uuid,
    lease: Lease,
    prices: Option<Prices>,
    /// All the call used so far, which the lease may not hold yet.
    used: Usage,
    sent: bool,
    ended: bool,
    cut: CancellationToken,
}

impl Gateway {
    fn lock_runs(&self) -> std::sync::MutexGuard<'_, HashMap<TokenDigest, Arc<Run>>> {
        self.inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_known(&self) -> std::sync::MutexGuard<'_, HashMap<TokenDigest, Instant>> {
        self.inner
            .known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn knows(&self, token: &TokenDigest) -> bool {
        self.lock_known().contains_key(token)
    }

    fn know(&self, token: TokenDigest) {
        let now = Instant::now();
        let mut known = self.lock_known();
        known.retain(|_, last| now.duration_since(*last) < KNOWN);
        known.insert(token, now);
    }

    /// Counts a call of the open run `token` belongs to.
    pub(crate) async fn call(&self, token: &str) -> Result<Call, CallRefusal> {
        let token = digest(token);
        let id = Uuid::now_v7();
        let inner = &self.inner;
        let slot = Slot::take(self, token).ok_or(CallRefusal::TooMany)?;
        let begun = within(ADMISSION, async {
            let _turn = slot.run.turn.lock().await;
            let _lookup = if self.knows(&token) {
                None
            } else {
                inner.lookups.acquire().await.ok()
            };
            inner
                .store
                .begin_call(&token, id, inner.replica, inner.upkeep.ttl, MAX_CALLS)
                .await
        })
        .await?;
        let lease = match begun {
            Begun::Yes(lease) => {
                self.know(token);
                *lease
            }
            Begun::Unknown => return Err(CallRefusal::Unknown),
            Begun::TooMany => return Err(CallRefusal::TooMany),
        };
        let prices: Option<Prices> = lease
            .prices
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(CallRefusal::Prices)?;
        let cut = CancellationToken::new();
        self.lock_calls().insert(id, cut.clone());
        Ok(Call {
            gateway: self.clone(),
            slot: Arc::new(slot),
            id,
            used: Usage {
                tokens: Tokens::default(),
                cost: prices.as_ref().map(|_| Usd::default()),
            },
            prices,
            lease,
            sent: false,
            ended: false,
            cut,
        })
    }
}

impl Call {
    pub(crate) fn run(&self) -> &str {
        &self.lease.run
    }

    pub(crate) fn api(&self) -> ModelApi {
        api(self.lease.kind)
    }

    pub(crate) fn base_url(&self) -> Option<&str> {
        self.lease.base_url.as_deref()
    }

    /// The model as its provider names it, without a thinking level.
    pub(crate) fn model(&self) -> &str {
        &self.lease.model
    }

    pub(crate) fn prices(&self) -> Option<&Prices> {
        self.prices.as_ref()
    }

    /// Whether nothing was left for the run to spend when the call began.
    pub(crate) fn spent(&self) -> bool {
        self.lease.spent
    }

    /// Cancelled once the call was ended elsewhere, and billed what it reserved.
    pub(crate) fn cut(&self) -> CancellationToken {
        self.cut.clone()
    }

    /// The provider's credential, opened for this lease alone.
    pub(crate) fn credential(&self) -> Result<Option<Secret>, CredentialError> {
        let binding = LeaseBinding {
            run: &self.lease.run,
            token: &self.slot.token,
            kind: self.lease.kind,
            base_url: self.lease.base_url.as_deref(),
        };
        self.lease
            .credential
            .as_ref()
            .map(|sealed| self.gateway.inner.key.open_lease(binding, sealed))
            .transpose()
    }

    pub(crate) async fn reserve(&self, reservation: Usage) -> Result<Reserved, StoreError> {
        let store = &self.gateway.inner.store;
        within(ADMISSION, async {
            let _turn = self.slot.run.turn.lock().await;
            store.reserve(&self.lease.run, self.id, reservation).await
        })
        .await
    }

    /// Says that the provider may have the call from now on, and bill it.
    pub(crate) fn sent(&mut self) {
        self.sent = true;
    }

    /// Bills the run what the call used since the last charge. One the database misses is part
    /// of the next, as each bills the call's total.
    pub(crate) async fn charge(&mut self, used: Usage) {
        self.used = self.used + used;
        let store = &self.gateway.inner.store;
        let charged = within(BILLING, async {
            let _turn = self.slot.run.turn.lock().await;
            store.charge(&self.lease.run, self.id, self.used).await
        });
        match charged.await {
            Ok(Standing::UnderWay) => {}
            Ok(Standing::Ended) => self.cut.cancel(),
            Err(error) => {
                tracing::warn!(run = self.lease.run, call = %self.id, %error, "cannot bill a call under way yet");
            }
        }
    }

    /// Ends the call, billed what it used, and what it still reserves too when
    /// `bill_reserved`: what a call that failed once the provider had it may have cost.
    pub(crate) async fn end(mut self, bill_reserved: bool) {
        self.ended = true;
        self.finish(bill_reserved).await;
    }

    async fn finish(&self, bill_reserved: bool) {
        let store = &self.gateway.inner.store;
        let mut retries = END_RETRIES.iter();
        loop {
            let ended = within(BILLING, async {
                let _turn = self.slot.run.turn.lock().await;
                store
                    .end_call(&self.lease.run, self.id, self.used, bill_reserved)
                    .await
            });
            match ended.await {
                Ok(_) => break,
                Err(error) => {
                    let Some(delay) = retries.next() else {
                        tracing::error!(run = self.lease.run, call = %self.id, %error, "cannot end a call: it is billed what it reserved once it expires");
                        break;
                    };
                    tracing::warn!(run = self.lease.run, call = %self.id, %error, "cannot end a call yet, trying again");
                    tokio::time::sleep(*delay).await;
                }
            }
        }
        self.gateway.lock_calls().remove(&self.id);
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.gateway.lock_calls().remove(&self.id);
            return;
        };
        let rest = Self {
            gateway: self.gateway.clone(),
            slot: Arc::clone(&self.slot),
            lease: self.lease.clone(),
            prices: None,
            cut: self.cut.clone(),
            ended: true,
            ..*self
        };
        let bill_reserved = self.sent;
        self.gateway
            .inner
            .tasks
            .spawn_on(async move { rest.finish(bill_reserved).await }, &runtime);
    }
}
