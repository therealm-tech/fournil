//! The ports between fournil's components and the outside: one trait per kind of adapter.
//! The `mock` feature generates a `Mock<Port>` for each, for the tests of their users.

pub mod artifacts;
pub mod broker;
pub mod engine;
pub mod event_log;
pub mod forge;
pub mod gateway;
pub mod notifier;
pub mod runner;

use std::time::Duration;

/// An error any adapter can raise, sorted by what its caller can do about it.
#[derive(Debug, thiserror::Error)]
pub enum PortError {
    #[error("not found: {0}")]
    NotFound(String),
    /// Wait, then try again.
    #[error("rate limited")]
    RateLimited { retry_after: Option<Duration> },
    /// A credential or a permission is missing: the operator must act.
    #[error("denied: {0}")]
    Denied(String),
    /// Worth retrying on the next tick: a network error, a 5xx, a busy file.
    #[error(transparent)]
    Transient(BoxError),
    #[error(transparent)]
    Other(BoxError),
}

/// Adapters wrap errors of their own types, which the domain cannot name.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

pub type PortResult<T> = Result<T, PortError>;
