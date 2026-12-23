use std::future::Future;

use super::PortResult;
use crate::budget::Usage;
use crate::run::{RunId, RunModel, Usd};
use crate::secret::Secret;

/// How a run reaches its model: fournil's gateway in front of the model's provider, and the
/// run's own token, which spends the run's budget and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayAccess {
    /// Where the run's engine sends what it would send the provider, under the provider's own
    /// paths.
    pub base_url: String,
    pub token: Secret,
}

/// What stands between the runs and the model providers: it holds their credentials, and
/// counts what each run uses from the providers' answers, never from what the run says.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait ModelGateway: Send + Sync {
    /// Lets the run reach `model` until [`ModelGateway::close`], and refuses it a call once it
    /// has spent `budget`. With none, no amount ever refuses it one, and what it uses is
    /// counted all the same.
    ///
    /// # Errors
    ///
    /// The run is already open, or the gateway cannot be reached.
    fn open(
        &self,
        run: &RunId,
        model: &RunModel,
        budget: Option<Usd>,
    ) -> impl Future<Output = PortResult<GatewayAccess>> + Send;

    /// What the run used so far, once it differs from `known`: at once when it already does,
    /// never once the run is closed.
    fn used(&self, run: &RunId, known: Usage) -> impl Future<Output = Usage> + Send;

    /// Refuses the run's token from then on, waits a while for the calls under way to end, and
    /// returns all the run used; what an unknown run used is nothing.
    ///
    /// # Errors
    ///
    /// The gateway cannot be reached.
    fn close(&self, run: &RunId) -> impl Future<Output = PortResult<Usage>> + Send;
}
