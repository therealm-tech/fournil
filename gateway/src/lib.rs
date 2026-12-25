//! The model gateway: the runs reach their model provider through it, each with a token of its
//! own, while the provider's credential stays out of their reach. It counts what each run uses
//! from the provider's answers and refuses a run's calls once its budget is spent. fournil runs
//! it in its own process for the runs on its host, and drives `fournil gateway`, a process of
//! its own, through its control API for the runs in pods.

mod command;
mod control;
mod remote;
mod request;
mod server;
mod usage;
mod wire;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::budget::{Tokens, Usage};
use domain::ports::gateway::{GatewayAccess, ModelGateway};
use domain::ports::{PortError, PortResult};
use domain::run::{ModelAccess, Prices, RunId, RunModel, Usd};
use domain::secret::Secret;
use rand::Rng as _;
use sha2::{Digest as _, Sha256};
use tokio::sync::{Semaphore, watch};

pub use crate::command::{Args, CommandError, read_control_token, serve};
pub use crate::control::{CONTROL_TOKEN_BYTES, control_router};
pub use crate::remote::RemoteGateway;
pub use crate::server::{PATH, router, serve_runs};

/// Where Anthropic's API is.
pub const ANTHROPIC: &str = "https://api.anthropic.com";
/// How long closing a run waits for its calls under way, whose answers hold their usage.
const DRAIN: Duration = Duration::from_secs(60);
/// pi takes a key holding this for a Claude subscription's token, and speaks to Anthropic as a
/// subscription does: the token of a run on a subscription carries it.
const SUBSCRIPTION_PREFIX: &str = "sk-ant-oat01-fournil-";
const TOKEN_PREFIX: &str = "fournil-";

type Digest = [u8; 32];

fn digest(token: &str) -> Digest {
    Sha256::digest(token.as_bytes()).into()
}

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

/// The model of a run as the gateway forwards to it.
#[derive(Debug, Clone)]
pub(crate) enum Upstream {
    Anthropic {
        base_url: String,
        auth: AnthropicAuth,
    },
    Openai {
        base_url: String,
        key: Option<Secret>,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum AnthropicAuth {
    ApiKey(Secret),
    /// A Claude subscription's OAuth token, sent as a bearer.
    Subscription(Secret),
}

/// The most calls of one run under way at once.
pub(crate) const MAX_CALLS: usize = 8;

/// One open run: what it may call, and what it used.
pub(crate) struct Lease {
    pub(crate) run: RunId,
    pub(crate) upstream: Upstream,
    /// The model as its provider names it, without a thinking level.
    pub(crate) model: String,
    pub(crate) prices: Option<Prices>,
    /// `None` for no limit: the usage is reserved and counted all the same.
    budget: Option<Usd>,
    usage: watch::Sender<Usage>,
    /// What the calls under way may still use, beyond what they were charged: each reserves
    /// its whole input and output before it is forwarded.
    outstanding: Mutex<Usage>,
    /// The calls under way.
    calls: watch::Sender<usize>,
    /// Whether the run is being closed: its calls let in already reserve nothing more.
    released: AtomicBool,
    /// Whether the run was closed before its calls ended: they then count no further.
    closed: watch::Sender<bool>,
}

impl Lease {
    pub(crate) fn spent(&self) -> bool {
        self.usage.borrow().spends(self.budget)
    }

    pub(crate) fn closed(&self) -> watch::Receiver<bool> {
        self.closed.subscribe()
    }

    fn nothing(&self) -> Usage {
        Usage {
            tokens: Tokens::default(),
            cost: self.prices.as_ref().map(|_| Usd::default()),
        }
    }
}

/// One call under way, counted until it drops, with what it reserved and was not charged yet.
pub(crate) struct CallGuard {
    lease: Arc<Lease>,
    remaining: Usage,
}

impl CallGuard {
    pub(crate) fn lease(&self) -> &Lease {
        &self.lease
    }

    /// Reserves `reservation` for the call, unless what the run used and what its other calls
    /// under way reserved already spend its budget: a run spends at most one call past it.
    pub(crate) fn reserve(&mut self, reservation: Usage) -> Reserved {
        let mut outstanding = lock(&self.lease.outstanding);
        if self.lease.released.load(Ordering::SeqCst) {
            return Reserved::Closed;
        }
        if self.lease.spent() {
            return Reserved::Spent;
        }
        if (*self.lease.usage.borrow() + *outstanding).spends(self.lease.budget) {
            return Reserved::Held;
        }
        *outstanding = *outstanding + reservation;
        self.remaining = self.remaining + reservation;
        Reserved::Yes
    }

    /// Charges the run what the call reserved and was not charged yet: what a call that failed
    /// once the provider had it may have cost.
    pub(crate) fn charge_reserved(&mut self) {
        let remaining = std::mem::replace(&mut self.remaining, self.lease.nothing());
        let mut outstanding = lock(&self.lease.outstanding);
        *outstanding = minus(*outstanding, remaining);
        self.lease
            .usage
            .send_modify(|usage| *usage = *usage + remaining);
    }

    /// Charges `used` to the run, out of what the call reserved.
    pub(crate) fn charge(&mut self, used: Usage) {
        let taken = least(used, self.remaining);
        self.remaining = minus(self.remaining, taken);
        let mut outstanding = lock(&self.lease.outstanding);
        *outstanding = minus(*outstanding, taken);
        self.lease.usage.send_modify(|usage| *usage = *usage + used);
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        let mut outstanding = lock(&self.lease.outstanding);
        *outstanding = minus(*outstanding, self.remaining);
        drop(outstanding);
        self.lease.calls.send_modify(|calls| *calls -= 1);
    }
}

fn least(a: Usage, b: Usage) -> Usage {
    Usage {
        tokens: Tokens(a.tokens.0.min(b.tokens.0)),
        cost: a.cost.zip(b.cost).map(|(a, b)| Usd(a.0.min(b.0))),
    }
}

fn minus(a: Usage, b: Usage) -> Usage {
    Usage {
        tokens: Tokens(a.tokens.0.saturating_sub(b.tokens.0)),
        cost: a.cost.zip(b.cost).map(|(a, b)| Usd((a.0 - b.0).max(0.0))),
    }
}

/// Whether a call could reserve what it may use.
pub(crate) enum Reserved {
    Yes,
    /// The run is being closed.
    Closed,
    Spent,
    /// The run's other calls under way hold the rest of its budget.
    Held,
}

/// Why a call is not let in.
pub(crate) enum CallRefusal {
    Unknown,
    TooMany,
}

struct Inner {
    base_url: String,
    anthropic: String,
    drain: Duration,
    client: reqwest::Client,
    leases: Mutex<HashMap<Digest, Arc<Lease>>>,
    runs: Mutex<HashMap<RunId, Digest>>,
    bodies: Arc<Semaphore>,
}

/// The gateway of every run. Cloning it shares it.
#[derive(Clone)]
pub struct Gateway {
    inner: Arc<Inner>,
}

#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("cannot build the gateway's HTTP client")]
    Client(#[source] reqwest::Error),
    #[error("`{0}` is not the URL of a gateway's control API")]
    ControlUrl(String),
}

/// Why a run cannot be let in.
#[derive(Debug, thiserror::Error)]
#[error("the run {0} already reaches its model")]
pub(crate) struct AlreadyOpen(RunId);

impl Gateway {
    /// The gateway the runs reach under `base_url`, where [`router`] is served: `PATH` on a
    /// listener the runs reach.
    ///
    /// # Errors
    ///
    /// The HTTP client cannot be built.
    pub fn new(base_url: impl Into<String>) -> Result<Self, GatewayError> {
        // A provider's redirect would carry its credential to another host.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_mins(10))
            .build()
            .map_err(GatewayError::Client)?;
        Ok(Self {
            inner: Arc::new(Inner {
                base_url: base_url.into().trim_end_matches('/').to_owned(),
                anthropic: ANTHROPIC.to_owned(),
                drain: DRAIN,
                client,
                leases: Mutex::default(),
                runs: Mutex::default(),
                bodies: Arc::new(Semaphore::new(server::BODIES_MIB)),
            }),
        })
    }

    /// The same gateway, reaching Anthropic's API at `url` and waiting `drain` for the calls
    /// under way when a run closes: for tests.
    ///
    /// # Panics
    ///
    /// When the gateway is already shared.
    #[must_use]
    pub fn with_anthropic(mut self, url: &str, drain: Duration) -> Self {
        let inner = Arc::get_mut(&mut self.inner).expect("a gateway not shared yet");
        url.trim_end_matches('/').clone_into(&mut inner.anthropic);
        inner.drain = drain;
        self
    }

    pub(crate) fn client(&self) -> &reqwest::Client {
        &self.inner.client
    }

    pub(crate) fn bodies(&self) -> &Arc<Semaphore> {
        &self.inner.bodies
    }

    /// The open run `token` belongs to.
    #[cfg(test)]
    pub(crate) fn lease(&self, token: &str) -> Option<Arc<Lease>> {
        lock(&self.inner.leases).get(&digest(token)).cloned()
    }

    /// Counts a call of the open run `token` belongs to, under the lock a close takes, so that
    /// a close waits for every call it did not refuse.
    pub(crate) fn call(&self, token: &str) -> Result<CallGuard, CallRefusal> {
        let leases = lock(&self.inner.leases);
        let lease = leases.get(&digest(token)).ok_or(CallRefusal::Unknown)?;
        if *lease.calls.borrow() >= MAX_CALLS {
            return Err(CallRefusal::TooMany);
        }
        lease.calls.send_modify(|calls| *calls += 1);
        Ok(CallGuard {
            remaining: Usage {
                tokens: Tokens::default(),
                cost: lease.nothing().cost,
            },
            lease: Arc::clone(lease),
        })
    }

    fn upstream(&self, access: &ModelAccess) -> Upstream {
        match access {
            ModelAccess::AnthropicApiKey(key) => Upstream::Anthropic {
                base_url: self.inner.anthropic.clone(),
                auth: AnthropicAuth::ApiKey(key.clone()),
            },
            ModelAccess::ClaudeSubscription(token) => Upstream::Anthropic {
                base_url: self.inner.anthropic.clone(),
                auth: AnthropicAuth::Subscription(token.clone()),
            },
            ModelAccess::OpenaiCompatible { base_url, key } => Upstream::Openai {
                base_url: base_url.trim_end_matches('/').to_owned(),
                key: key.clone(),
            },
        }
    }

    /// Whether `run` is open.
    pub(crate) fn is_open(&self, run: &RunId) -> bool {
        lock(&self.inner.runs).contains_key(run)
    }

    /// Lets `run` in, as [`ModelGateway::open`] does.
    pub(crate) fn admit(
        &self,
        run: &RunId,
        model: &RunModel,
        budget: Option<Usd>,
    ) -> Result<GatewayAccess, AlreadyOpen> {
        let token = self.open_lease(run, model, budget)?;
        let path = match model.access {
            ModelAccess::AnthropicApiKey(_) | ModelAccess::ClaudeSubscription(_) => {
                server::ANTHROPIC_PATH
            }
            ModelAccess::OpenaiCompatible { .. } => server::OPENAI_PATH,
        };
        tracing::debug!(%run, model = %model.id.0, ?budget, "the run reaches its model");
        Ok(GatewayAccess {
            base_url: format!("{}{path}", self.inner.base_url),
            token,
        })
    }

    /// Refuses the token of `run`, waits for its calls under way, and returns what it used,
    /// or `None` for a run it does not know. Calls still under way after the drain stop, and
    /// what they reserved is charged in full.
    pub(crate) async fn release(&self, run: &RunId) -> Option<Usage> {
        let key = lock(&self.inner.runs).remove(run)?;
        let lease = lock(&self.inner.leases).remove(&key)?;
        // Under the lock reserving takes, so that no call reserves once this returns.
        let reserved = lock(&lease.outstanding);
        lease.released.store(true, Ordering::SeqCst);
        drop(reserved);
        let mut calls = lease.calls.subscribe();
        if tokio::time::timeout(self.inner.drain, calls.wait_for(|calls| *calls == 0))
            .await
            .is_err()
        {
            // Charged and closed under one lock, so that no call frees what it reserved between.
            let mut reserved = lock(&lease.outstanding);
            let outstanding = std::mem::replace(&mut *reserved, lease.nothing());
            lease
                .usage
                .send_modify(|usage| *usage = *usage + outstanding);
            lease.closed.send_replace(true);
            drop(reserved);
            tracing::warn!(%run, calls = *calls.borrow(), tokens = outstanding.tokens.0, cost = ?outstanding.cost, "the run closed with calls still under way, charged what they reserved");
        }
        let usage = *lease.usage.borrow();
        tracing::debug!(%run, tokens = usage.tokens.0, cost = ?usage.cost, "the run no longer reaches its model");
        Some(usage)
    }

    fn open_lease(
        &self,
        run: &RunId,
        model: &RunModel,
        budget: Option<Usd>,
    ) -> Result<Secret, AlreadyOpen> {
        let mut runs = lock(&self.inner.runs);
        if runs.contains_key(run) {
            return Err(AlreadyOpen(run.clone()));
        }
        let prefix = match model.access {
            ModelAccess::ClaudeSubscription(_) => SUBSCRIPTION_PREFIX,
            ModelAccess::AnthropicApiKey(_) | ModelAccess::OpenaiCompatible { .. } => TOKEN_PREFIX,
        };
        let token = new_token(prefix);
        let lease = Lease {
            run: run.clone(),
            upstream: self.upstream(&model.access),
            model: provider_model(&model.id.0).to_owned(),
            prices: model.prices.clone(),
            budget,
            usage: watch::Sender::new(Usage {
                tokens: Tokens::default(),
                cost: model.prices.as_ref().map(|_| Usd::default()),
            }),
            outstanding: Mutex::new(Usage {
                tokens: Tokens::default(),
                cost: model.prices.as_ref().map(|_| Usd::default()),
            }),
            calls: watch::Sender::new(0),
            released: AtomicBool::new(false),
            closed: watch::Sender::new(false),
        };
        let key = digest(token.expose());
        lock(&self.inner.leases).insert(key, Arc::new(lease));
        runs.insert(run.clone(), key);
        Ok(token)
    }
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

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ModelGateway for Gateway {
    fn open(
        &self,
        run: &RunId,
        model: &RunModel,
        budget: Option<Usd>,
    ) -> impl Future<Output = PortResult<GatewayAccess>> + Send {
        std::future::ready(
            self.admit(run, model, budget)
                .map_err(|error| PortError::Other(Box::new(error))),
        )
    }

    async fn used(&self, run: &RunId, known: Usage) -> Usage {
        let lease = lock(&self.inner.runs)
            .get(run)
            .and_then(|key| lock(&self.inner.leases).get(key).cloned());
        let Some(lease) = lease else {
            return std::future::pending().await;
        };
        let mut usage = lease.usage.subscribe();
        let changed = usage
            .wait_for(|usage| *usage != known)
            .await
            .map(|usage| *usage);
        match changed {
            Ok(usage) => usage,
            Err(_) => std::future::pending().await,
        }
    }

    async fn close(&self, run: &RunId) -> PortResult<Usage> {
        self.release(run)
            .await
            .ok_or_else(|| PortError::NotFound(format!("the run {run} at the model gateway")))
    }
}

#[cfg(test)]
mod tests;
