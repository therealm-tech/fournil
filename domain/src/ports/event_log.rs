use std::future::Future;

use super::PortResult;
use crate::event::{Event, EventId, NewEvent};

/// The append-only history of what fournil observed and did. It is never read back to
/// rebuild state. The log mints each event's id when it stores it, and returns it.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait EventLog: Send + Sync {
    fn append(&self, event: &NewEvent) -> impl Future<Output = PortResult<EventId>> + Send;
}

/// A place in the log, after the last event read. The default is its start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position(pub i64);

/// Reads the log back, for a component whose only record it is.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait EventHistory: Send + Sync {
    /// The events of `types` stored since `after`, in the order of the log, and the position
    /// to go on from. One this version of fournil cannot read is left out.
    fn since(
        &self,
        after: Position,
        types: &'static [&'static str],
    ) -> impl Future<Output = PortResult<(Vec<Event>, Position)>> + Send;
}
