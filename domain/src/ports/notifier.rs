use std::future::Future;

use super::PortResult;
use crate::event::Event;

/// Sends the events a person must act on, those [`EventKind::needs_attention`] selects, and
/// skips the others, including the types it does not know. It only sends: answers come back
/// through the issue.
///
/// Best-effort: a failed post is not retried, and an event delivered twice is posted twice,
/// since chat webhooks take no idempotency key. The event stays in the log and the state on
/// the issue.
///
/// [`EventKind::needs_attention`]: crate::event::EventKind::needs_attention
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Notifier: Send + Sync {
    fn notify(&self, event: &Event) -> impl Future<Output = PortResult<()>> + Send;
}
