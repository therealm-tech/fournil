use std::future::Future;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::PortResult;
use crate::budget::Usage;
use crate::run::{RunId, RunModel, Usd};
use crate::secret::Secret;

/// How a run reaches its model: fournil's gateway in front of the model's provider, and the
/// run's own token, which spends the run's budget and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayAccess {
    /// Where the run's engine sends what it would send the provider, under the provider's own
    /// paths.
    pub base_url: String,
    #[serde(skip, default = "Secret::left_out")]
    pub token: Secret,
}

/// The day of a named budget, which every run counted in it spends together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SharedDay {
    pub budget: Uuid,
    /// The day the run starts, UTC.
    pub day: jiff::civil::Date,
    /// What the budget allows that day.
    pub limit: Usd,
    /// What the runs already recorded spent of it: a floor under what the gateway counted.
    pub spent: Usd,
}

/// What a run gets to spend, and on which model.
#[derive(Debug, Clone, PartialEq)]
pub struct Opening {
    pub run: RunId,
    pub model: RunModel,
    /// With none, no amount of its own ever refuses the run a call, and what it uses is counted
    /// all the same.
    pub budget: Option<Usd>,
    /// The day the run shares, when its budget has a daily amount.
    pub day: Option<SharedDay>,
}

/// What a run used, and whether nothing is left for it to spend.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Metered {
    pub usage: Usage,
    /// Its own budget is spent, or the day it shares with other runs is.
    pub spent: bool,
}

/// Lets runs reach their model: only the scheduler does, which alone opens the providers'
/// credentials.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait ModelLeases: Send + Sync {
    /// Lets the run reach its model until its lease is closed, with the credential sealed so
    /// that the gateway alone opens it.
    ///
    /// # Errors
    ///
    /// The run already has a lease, or the lease cannot be sealed or written.
    fn open(&self, opening: &Opening) -> impl Future<Output = PortResult<GatewayAccess>> + Send;

    /// Closes at once the lease of every run but those `active`, and returns what each used, or
    /// `None` for one whose lease cannot be closed, which the next call tries again: a
    /// run that did not start left it, a fournil that died, or a close that failed. Each lease
    /// stays, its token refused, until [`ModelLeases::forget`], so that what the run used is
    /// recorded first.
    ///
    /// # Errors
    ///
    /// The leases cannot be read.
    fn settle_all_but(
        &self,
        active: &[RunId],
    ) -> impl Future<Output = PortResult<Vec<(RunId, Option<Metered>)>>> + Send;

    /// Deletes the lease of a closed run, its credential with it.
    ///
    /// # Errors
    ///
    /// The lease cannot be deleted.
    fn forget(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;
}

/// What stands between the runs and the model providers, as a runner sees it: it counts what
/// each run uses from the providers' answers, never from what the run says.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait ModelGateway: Send + Sync {
    /// What the run used so far, once it differs from `known`: at once when it already does,
    /// never once the run is closed.
    fn used(&self, run: &RunId, known: Metered) -> impl Future<Output = Metered> + Send;

    /// Refuses the run's token from then on, waits a while for the calls under way to end, and
    /// returns all the run used. Closing it again returns the same, until it is forgotten.
    ///
    /// # Errors
    ///
    /// The run is unknown, or its lease cannot be read or closed.
    fn close(&self, run: &RunId) -> impl Future<Output = PortResult<Metered>> + Send;

    /// Deletes the lease of a closed run, once what it used is recorded.
    ///
    /// # Errors
    ///
    /// The lease cannot be deleted.
    fn forget(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;
}
