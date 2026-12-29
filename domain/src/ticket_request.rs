//! A ticket someone asks the API to open: how the publisher, which alone reaches the forge for
//! it, answers the web UI.

use serde::{Deserialize, Serialize};

use crate::ticket::{IssueNumber, TicketId};

/// How a request to open a ticket ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Opening {
    Opened {
        issue: IssueNumber,
    },
    /// The dependency does not exist on its forge.
    MissingDependency {
        dependency: TicketId,
    },
    /// The dependency was closed without a merge: it can never be satisfied.
    ClosedDependency {
        dependency: TicketId,
    },
    /// The workspace's forge connection may not do this, or no longer serves the repository.
    Denied,
    /// The forge failed before it was asked to open the issue.
    Unavailable,
    /// The forge failed while it was opening the issue: it may be there.
    Unconfirmed,
}
