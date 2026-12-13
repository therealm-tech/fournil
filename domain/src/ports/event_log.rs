use std::future::Future;

use super::PortResult;
use crate::event::{EventId, NewEvent};

/// The append-only history of what fournil observed and did. It is never read back to
/// rebuild state. The log mints each event's id when it stores it, and returns it.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait EventLog: Send + Sync {
    fn append(&self, event: &NewEvent) -> impl Future<Output = PortResult<EventId>> + Send;
}
