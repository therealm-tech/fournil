use std::future::Future;

use uuid::Uuid;

use super::PortResult;
use crate::event::EventId;
use crate::outcome::Role;
use crate::run::RunId;
use crate::secret::Secret;
use crate::ticket::TicketId;

/// Who a run is to the broker, fixed by fournil when the run starts and never by the agent.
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerMessage {
    /// The id of its `message.posted` event.
    pub id: EventId,
    pub time: jiff::Timestamp,
    pub from: TicketId,
    pub text: String,
}

/// How a run reaches the broker: its MCP endpoint, the run's own token, and the messages the
/// ticket had not read, which are read once handed over here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerAccess {
    pub url: String,
    pub token: Secret,
    pub unread: Vec<BrokerMessage>,
}

/// Where the agents of a project share facts with one another while their tickets advance.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Broker: Send + Sync {
    /// Lets the run of `grant` in, until [`Broker::close`].
    fn open(&self, grant: Grant) -> impl Future<Output = PortResult<BrokerAccess>> + Send;

    /// Revokes the run's token: the broker refuses it from then on.
    fn close(&self, run: &RunId);
}
