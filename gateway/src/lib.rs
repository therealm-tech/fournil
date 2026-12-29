//! The model gateway: the runs reach their model provider through it, each with a token of its
//! own, while the provider's credential stays out of their reach. It counts what each run uses
//! from the provider's answers and refuses a run's calls once its budget is spent. What it
//! knows of a run is its lease in the database, so that any replica serves any call:
//! [`RunLeases`] opens and closes the leases, [`Gateway`] serves the calls under them.

mod call;
mod command;
mod leases;
mod request;
mod server;
mod usage;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use domain::run::ModelApi;
use sha2::{Digest as _, Sha256};
use store_postgres::credentials::OpeningKey;
use store_postgres::leases::{Leases, TokenDigest, within};
use store_postgres::providers::ProviderKind;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use uuid::Uuid;

use crate::call::Run;

pub use crate::command::{Args, CommandError, serve};
pub use crate::leases::{LeaseError, RunLeases, RunMeter};
pub use crate::server::{router, serve_runs};

/// Where the gateway is served, under the listener the runs reach.
pub const PATH: &str = "/models";
/// Where Anthropic's API is.
pub const ANTHROPIC: &str = "https://api.anthropic.com";
/// How long closing a run waits for its calls under way, whose answers hold their usage, and
/// how long a replica that stops waits for its own.
const DRAIN: Duration = Duration::from_secs(60);
/// How long one pass over the calls of the replicas that died may take.
const REAPING: Duration = Duration::from_secs(60);
/// The connections a replica's calls share.
const CONNECTIONS: u32 = 10;
/// The most tokens never seen looked up at once, below [`CONNECTIONS`]: such calls, which cost
/// nothing to make, never hold back those of the runs already served.
const LOOKUPS: usize = 4;
/// How long the server lets a statement of a call run.
const STATEMENT: Duration = Duration::from_secs(5);
/// The most calls of one run under way at once, whatever replicas they go through.
pub(crate) const MAX_CALLS: i32 = 8;

fn digest(token: &str) -> TokenDigest {
    Sha256::digest(token.as_bytes()).into()
}

fn api(kind: ProviderKind) -> ModelApi {
    match kind {
        ProviderKind::AnthropicApiKey => ModelApi::Anthropic,
        ProviderKind::ClaudeSubscription => ModelApi::ClaudeSubscription,
        ProviderKind::OpenaiCompatible => ModelApi::Openai,
    }
}

/// How a replica keeps its calls under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Upkeep {
    /// The time between two renewals of the replica's calls, each also ending the calls of the
    /// replicas that died.
    pub every: Duration,
    /// How long a call lasts without a renewal before any replica bills what it reserved.
    pub ttl: Duration,
    /// How long a replica that stops waits for its calls under way.
    pub drain: Duration,
}

impl Upkeep {
    /// How long one renewal may take, well within the time a call lasts without one.
    fn patience(self) -> Duration {
        (self.ttl / 3).max(Duration::from_secs(5))
    }
}

impl Default for Upkeep {
    fn default() -> Self {
        Self {
            every: Duration::from_secs(5),
            ttl: Duration::from_secs(30),
            drain: DRAIN,
        }
    }
}

struct Inner {
    store: Leases,
    /// Opens the credentials of the leases, and nothing else.
    key: OpeningKey,
    replica: Uuid,
    upkeep: Upkeep,
    anthropic: String,
    client: reqwest::Client,
    bodies: Arc<Semaphore>,
    /// The replica's calls under way, each cancelled once it is ended elsewhere.
    calls: Mutex<HashMap<Uuid, CancellationToken>>,
    tasks: TaskTracker,
    runs: Mutex<HashMap<TokenDigest, Arc<Run>>>,
    /// The tokens a run was found for, and when last.
    known: Mutex<HashMap<TokenDigest, Instant>>,
    lookups: Semaphore,
}

/// One replica of the gateway. Cloning it shares it.
#[derive(Clone)]
pub struct Gateway {
    inner: Arc<Inner>,
}

#[derive(Debug, thiserror::Error)]
#[error("cannot build the gateway's HTTP client")]
pub struct GatewayError(#[source] reqwest::Error);

impl Gateway {
    /// A replica serving the runs whose leases are in `store`, their credentials sealed to
    /// `key`.
    ///
    /// # Errors
    ///
    /// The HTTP client cannot be built.
    pub fn new(store: &Leases, key: OpeningKey) -> Result<Self, GatewayError> {
        // A provider's redirect would carry its credential to another host.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_mins(10))
            .build()
            .map_err(GatewayError)?;
        Ok(Self {
            inner: Arc::new(Inner {
                store: store.apart(CONNECTIONS, STATEMENT),
                key,
                replica: Uuid::now_v7(),
                upkeep: Upkeep::default(),
                anthropic: ANTHROPIC.to_owned(),
                client,
                bodies: Arc::new(Semaphore::new(server::BODIES_MIB)),
                calls: Mutex::default(),
                tasks: TaskTracker::new(),
                runs: Mutex::default(),
                known: Mutex::default(),
                lookups: Semaphore::new(LOOKUPS),
            }),
        })
    }

    /// The same replica, reaching Anthropic's API at `url` and keeping its calls as `upkeep`
    /// says: for tests.
    ///
    /// # Panics
    ///
    /// When the gateway is already shared.
    #[must_use]
    pub fn with_anthropic(mut self, url: &str, upkeep: Upkeep) -> Self {
        let inner = Arc::get_mut(&mut self.inner).expect("a gateway not shared yet");
        url.trim_end_matches('/').clone_into(&mut inner.anthropic);
        inner.upkeep = upkeep;
        self
    }

    fn lock_calls(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, CancellationToken>> {
        self.inner
            .calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Renews the replica's calls and cancels those ended elsewhere, until `stop`, on a
    /// connection of its own, which no flood of calls holds and which a query that takes too long
    /// replaces.
    async fn renew_calls(self, stop: CancellationToken) {
        let Inner {
            store,
            replica,
            upkeep,
            ..
        } = &*self.inner;
        let mut apart = store.apart(1, upkeep.patience());
        while stop
            .run_until_cancelled(tokio::time::sleep(upkeep.every))
            .await
            .is_some()
        {
            let calls: Vec<Uuid> = self.lock_calls().keys().copied().collect();
            if calls.is_empty() {
                continue;
            }
            let renewed = apart.renew(*replica, &calls, upkeep.ttl);
            match within(upkeep.patience(), renewed).await {
                Ok(ended) => {
                    let under_way = self.lock_calls();
                    for call in ended {
                        if let Some(cut) = under_way.get(&call) {
                            cut.cancel();
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot renew the calls under way");
                    apart = store.apart(1, upkeep.patience());
                }
            }
        }
    }

    /// Ends the calls of the replicas that died, until `stop`, on a connection of its own too.
    async fn end_expired_calls(self, stop: CancellationToken) {
        let Inner { store, upkeep, .. } = &*self.inner;
        let mut apart = store.apart(1, upkeep.patience());
        while stop
            .run_until_cancelled(tokio::time::sleep(upkeep.every))
            .await
            .is_some()
        {
            match within(REAPING, apart.end_expired()).await {
                Ok(0) => {}
                Ok(ended) => tracing::warn!(
                    calls = ended,
                    "calls whose replica stopped renewing them, billed what they reserved"
                ),
                Err(error) => {
                    tracing::warn!(%error, "cannot end the calls no replica renews");
                    apart = store.apart(1, upkeep.patience());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
