//! What the scheduler asks of the publisher, and reads of the workspaces and of the alerts it sent.

use std::future::Future;

use domain::command::{Answer, Command};
use domain::event::Cause;
use domain::ports::PortResult;
use domain::repo::RepoRef;
use domain::run::{MirrorSpec, RunModel};
use domain::ticket::TicketId;
use domain::workspace::{Directory, ModelChoice};
use uuid::Uuid;

/// The queue of the only component that writes code to the forge. Every command is idempotent,
/// and logs what it did on the forge in the chain it was asked in.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Publisher: Send + Sync {
    /// Files `command` for `ticket`, unless it is there already, and gives its report once it is
    /// done. `urgent` when the ticket's next step waits for it.
    fn ask(
        &self,
        workspace: Uuid,
        ticket: &TicketId,
        command: &Command,
        cause: &Cause,
        urgent: bool,
    ) -> impl Future<Output = PortResult<Answer>> + Send;

    /// Takes back every command of `ticket` but those of `keep`, with their reports. One under
    /// way ends all the same.
    fn settle(
        &self,
        ticket: &TicketId,
        keep: &[Command],
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// The tickets with a command in the queue, done or not, each with the workspace that asked.
    fn tickets(&self) -> impl Future<Output = PortResult<Vec<(Uuid, TicketId)>>> + Send;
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

/// Which blocked tickets `ticket.stuck` was sent for, kept across restarts.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait StuckAlerts: Send + Sync {
    /// The `blocked_since` of the last alert recorded for `ticket`.
    fn last(
        &self,
        ticket: &TicketId,
    ) -> impl Future<Output = PortResult<Option<jiff::Timestamp>>> + Send;

    fn record(
        &self,
        ticket: &TicketId,
        blocked_since: jiff::Timestamp,
    ) -> impl Future<Output = PortResult<()>> + Send;
}

/// The workspaces, read from the database.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Workspaces: Send + Sync {
    /// Which workspace manages each repository, and its context, defaults and profiles.
    fn directory(&self) -> impl Future<Output = PortResult<Directory>> + Send;

    /// What a run of `workspace` reads of `repo`, which it manages or reads as context, through
    /// the connection the workspace attached it through.
    fn mirror(
        &self,
        workspace: Uuid,
        repo: &RepoRef,
    ) -> impl Future<Output = PortResult<MirrorSpec>> + Send;

    /// The model `choice` of `workspace`, with its provider's credential opened.
    fn model(
        &self,
        workspace: Uuid,
        choice: &ModelChoice,
    ) -> impl Future<Output = PortResult<Result<RunModel, Unavailable>>> + Send;
}
