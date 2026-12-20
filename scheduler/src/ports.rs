//! What the scheduler asks of the components that write to the forge on its behalf.

use std::future::Future;

use domain::config::RepositoryConfig;
use domain::event::Cause;
use domain::outcome::Verdict;
use domain::ports::PortResult;
use domain::ports::forge::{PullRequest, PullRequestId};
use domain::run::{Allotment, Charge, Manifest, MirrorSpec, Releaser, RunId, RunModel};
use domain::ticket::{Issue, Milestone, TicketId};
use domain::workspace::{Directory, ModelChoice};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Publication {
    Opened(PullRequest),
    /// The author's commits do not apply on the default branch.
    Conflict {
        files: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    UpToDate,
    /// Rebased on the default branch and pushed: CI runs again.
    Rebased,
    Conflict {
        files: Vec<String>,
    },
}

/// What a pull request changes against its base branch: what the auto-merge gates check.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Changes {
    pub files: Vec<String>,
    pub lines: u32,
}

/// The only component that writes code to the forge. Every call is idempotent, and logs what
/// it did on the forge in the chain `cause`.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Publisher: Send + Sync {
    /// Pushes the bundle of the author run `run` to the ticket's branch, and opens or updates
    /// its pull request.
    fn publish(
        &self,
        issue: &Issue,
        run: &Manifest,
        cause: &Cause,
    ) -> impl Future<Output = PortResult<Publication>> + Send;

    /// Rebases the pull request on its base branch when the branch lacks its head.
    fn update(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequest,
        cause: &Cause,
    ) -> impl Future<Output = PortResult<Update>> + Send;

    /// What the ticket's pull request changes, from where its branch leaves the base branch.
    fn changes(&self, ticket: &TicketId) -> impl Future<Output = PortResult<Changes>> + Send;

    /// Posts the verdict of the review run `run` as a comment, never as an approval, and only
    /// once however often it is asked to.
    fn post_verdict(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        run: &RunId,
        verdict: &Verdict,
        cause: &Cause,
    ) -> impl Future<Output = PortResult<()>> + Send;

    fn enable_auto_merge(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Runs the CI again as it is, after the author found the failure was not the change's.
    fn rerun_ci(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> impl Future<Output = PortResult<()>> + Send;
}

/// Starts the reviewer role on a pull request, in a session of its own.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Reviewer: Send + Sync {
    /// Starts the run `run` through the runner, which records it in the artifact store under
    /// the issue's ticket and milestone: the scheduler reads its verdict there.
    fn start(
        &self,
        run: RunId,
        issue: &Issue,
        pull_request: &PullRequest,
        allotment: Allotment,
        charge: Charge,
        mirrors: &[MirrorSpec],
    ) -> impl Future<Output = PortResult<()>> + Send;
}

/// Turns closed milestones into releases, and closes complete ones under `auto_release`.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait ReleaseCircuit: Send + Sync {
    /// Takes the next step of the repository's releases, from its milestones as just read; a
    /// release run it starts works with `releaser`, and none starts without one.
    fn advance(
        &self,
        repository: &RepositoryConfig,
        milestones: &[Milestone],
        releaser: Option<Releaser>,
        now: jiff::Timestamp,
        cause: &Cause,
    ) -> impl Future<Output = PortResult<()>> + Send;
}

/// Why a run cannot have its model.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unavailable {
    #[error("the workspace has no model provider {0}")]
    NoProvider(Uuid),
    #[error("the model provider has no credential")]
    NoCredential,
    #[error(
        "the model provider's credential is sealed, and fournil has no `[model_providers] private_key_file` to open it"
    )]
    NoKeyFile,
    #[error("the model provider's credential does not open with the keys of `[model_providers]`")]
    Unreadable,
}

/// The workspaces, read from the database.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Workspaces: Send + Sync {
    /// Which workspace holds each repository, and its defaults and profiles.
    fn directory(&self) -> impl Future<Output = PortResult<Directory>> + Send;

    /// The model `choice` of `workspace`, with its provider's credential opened.
    fn model(
        &self,
        workspace: Uuid,
        choice: &ModelChoice,
    ) -> impl Future<Output = PortResult<Result<RunModel, Unavailable>>> + Send;
}
