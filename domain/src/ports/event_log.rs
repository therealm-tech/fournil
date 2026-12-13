use std::future::Future;

use super::PortResult;
use crate::event::Event;

/// The append-only history of what fournil observed and did. It is never read back to
/// rebuild state.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait EventLog: Send + Sync {
    fn append(&self, event: &Event) -> impl Future<Output = PortResult<()>> + Send;
}
