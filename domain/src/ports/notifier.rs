use std::future::Future;

use super::PortResult;
use crate::event::Event;

/// Sends the events a person must act on, those [`Event::needs_attention`] selects. It only
/// sends: answers come back through the issue.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Notifier: Send + Sync {
    fn notify(&self, event: &Event) -> impl Future<Output = PortResult<()>> + Send;
}
