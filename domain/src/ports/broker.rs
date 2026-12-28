use std::future::Future;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::PortResult;
use crate::event::EventId;
use crate::outcome::Role;
use crate::run::RunId;
use crate::secret::Secret;
use crate::ticket::TicketId;

/// Who a run is to the broker, fixed by fournil when it asks for the run and never by the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// The workspace the run is charged to: runs of two workspaces never share messages.
    pub workspace: Uuid,
    /// The projects of its ticket: it posts to them all and reads them all.
    pub projects: Vec<String>,
    pub ticket: TicketId,
    pub run: RunId,
    pub role: Role,
}

/// A message another ticket of its projects posted, as it reaches an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerMessage {
    /// The id of its `message.posted` event.
    pub id: EventId,
    pub time: jiff::Timestamp,
    pub from: TicketId,
    pub text: String,
}

/// How a run reaches the broker: its MCP endpoint, the run's own token, and the messages the
/// ticket had not read, which the run starts with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerAccess {
    pub url: String,
    #[serde(skip, default = "Secret::left_out")]
    pub token: Secret,
    pub unread: Vec<BrokerMessage>,
}

/// Lets runs reach the broker, where the agents of a project share facts while their tickets
/// advance: only the scheduler does.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait BrokerAccesses: Send + Sync {
    /// Lets the run of `grant` in from when it is asked for until it ends, and hands it the messages
    /// its ticket has not read.
    ///
    /// # Errors
    ///
    /// The role reaches no broker, the run already has an access, or it cannot be written.
    fn open(&self, grant: &Grant) -> impl Future<Output = PortResult<BrokerAccess>> + Send;

    /// Records that the run read the messages it was handed, once its engine started. Doing it again
    /// changes nothing.
    ///
    /// # Errors
    ///
    /// The event log cannot be written.
    fn started(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;

    /// Deletes the accesses of the runs no longer filed. The messages one that never started was
    /// handed are unread again.
    ///
    /// # Errors
    ///
    /// The accesses cannot be deleted.
    fn sweep(&self) -> impl Future<Output = PortResult<()>> + Send;
}
