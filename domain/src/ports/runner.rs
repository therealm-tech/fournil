use std::collections::BTreeSet;
use std::future::Future;

use uuid::Uuid;

use super::PortResult;
use crate::event::{Cause, RunStarted};
use crate::repo::RepoRef;
use crate::run::{RunId, RunSpec};
use crate::ticket::TicketId;

/// Where an agent runs. A run's result is its manifest in the artifact store: the scheduler
/// reads it once the run has ended.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Runner: Send + Sync {
    /// Prepares the workspace, starts the engine in it, and returns as soon as it runs.
    fn start(&self, spec: RunSpec) -> impl Future<Output = PortResult<()>> + Send;

    /// Completes once `run` is no longer going, at once for one this runner does not have.
    fn ended(&self, run: &RunId) -> impl Future<Output = ()> + Send;

    /// Stops `run`, whether it goes or starts, and waits for its end.
    fn cancel(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;

    /// Stops `run` as [`Runner::shutdown`] does, and waits for its end: its manifest keeps no
    /// end, for its session to be resumed elsewhere.
    fn interrupt(&self, run: &RunId) -> impl Future<Output = ()> + Send;

    /// The runs whose container or pod is there without this runner following them: those of
    /// another runner, or of one that died.
    ///
    /// # Errors
    ///
    /// The containers or the pods cannot be listed.
    fn unfollowed(&self) -> impl Future<Output = PortResult<Vec<RunId>>> + Send;

    /// Removes the container or the pod of a run nobody follows any more; one already gone is no
    /// error.
    ///
    /// # Errors
    ///
    /// It cannot be removed.
    fn discard(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;

    /// Erases the runner's mirrors but those of the repositories `attached` to each workspace.
    ///
    /// # Errors
    ///
    /// The mirrors cannot be listed.
    fn keep_mirrors(
        &self,
        attached: &BTreeSet<(Uuid, RepoRef)>,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Stops every run and waits for them, when fournil stops: their manifests keep no end, and
    /// the next scheduler resumes their sessions. None starts from then on.
    fn shutdown(&self) -> impl Future<Output = ()> + Send;
}

/// Why a run is asked to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopping {
    /// With [`Runs::cancel`].
    Cancelled,
    /// With [`Runs::disconnect`].
    ConnectionLost,
    /// For going past the longest its quota lets a run last.
    TimedOut,
}

/// A run the scheduler asked for, until it forgets it.
#[derive(Debug, Clone, PartialEq)]
pub struct FiledRun {
    pub run: RunId,
    pub workspace: Uuid,
    /// Whose quota it counts in, whatever became of its workspace since.
    pub quota_holder: Uuid,
    pub ticket: TicketId,
    pub filed_at: jiff::Timestamp,
    /// What the event log is to hold once the run has started, in the chain it was asked in. None
    /// when another version of fournil wrote it in a form this one does not read.
    pub announcement: Option<(RunStarted, Cause)>,
    /// `None` until its engine runs: it has no manifest before.
    pub started_at: Option<jiff::Timestamp>,
    pub announced: bool,
    /// Why it was asked to stop; `None` while it goes on.
    pub stopping: Option<Stopping>,
    pub ended: bool,
    /// Why it ended without having started.
    pub failure: Option<String>,
}

/// The runs asked of the runners: each call files what it asks, which a runner does later.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Runs: Send + Sync {
    /// Asks for the run of `spec`, whose ticket has no other.
    fn start(
        &self,
        spec: &RunSpec,
        announcement: &RunStarted,
        cause: &Cause,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Asks for the end of `run`, which goes on until [`Runs::list`] says it ended. Asked twice,
    /// it changes nothing.
    fn cancel(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;

    /// [`Runs::cancel`], for a run whose workspace no longer reaches its repository.
    fn disconnect(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;

    /// Every run asked for and not forgotten, the oldest first.
    fn list(&self) -> impl Future<Output = PortResult<Vec<FiledRun>>> + Send;

    /// Records that the event log holds the announcement of `run`.
    fn announced(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;

    /// Forgets `run`, once it ended.
    fn forget(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;
}
