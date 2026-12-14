use std::future::Future;

use super::PortResult;
use crate::run::{ReleaseRun, ReleaseSpec, RunId, RunSpec};

/// Where an agent runs. A run's result is its manifest in the artifact store: the scheduler
/// reads it once the run is no longer active.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Runner: Send + Sync {
    /// Prepares the workspace, starts the engine in it, and returns as soon as it runs.
    fn start(&self, spec: RunSpec) -> impl Future<Output = PortResult<()>> + Send;

    /// The runs still alive, which a restarted scheduler reattaches to.
    fn list_active(&self) -> impl Future<Output = PortResult<Vec<RunId>>> + Send;

    fn cancel(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;

    /// Runs the releaser to its end, and saves the bundle of its commit as `spec.run`'s in the
    /// artifact store. A releaser that runs out of time, or whose commit cannot be bundled,
    /// ends as `crashed`.
    ///
    /// # Errors
    ///
    /// When the engine cannot start, and [`super::PortError::Transient`] when the runner stops
    /// the run: it runs again.
    fn release(&self, spec: ReleaseSpec) -> impl Future<Output = PortResult<ReleaseRun>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_mocked_port_is_awaited_on_another_task() {
        let mut runner = MockRunner::new();
        runner
            .expect_list_active()
            .returning(|| Box::pin(async { Ok(vec![RunId("r1".into())]) }));

        let active = tokio::spawn(async move { runner.list_active().await }).await;

        assert_eq!(active.unwrap().unwrap(), [RunId("r1".into())]);
    }
}
