use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::PortResult;
use crate::outcome::{Outcome, Role};
use crate::run::{RunDirs, RunSpec, SessionId, Usd};

/// The process a runner starts for an engine. The runner starts it with an emptied
/// environment: `env` is all the engine gets, beside what the operator passes through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub stdin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum StopReason {
    BudgetSpent,
    Error(String),
}

/// What an engine reports while it runs, read from its output stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "engine_event", rename_all = "snake_case")]
pub enum EngineEvent {
    SessionStarted {
        session: SessionId,
    },
    Activity {
        summary: String,
    },
    Finished {
        outcome: Outcome,
        session: SessionId,
        cost: Usd,
    },
    /// The engine ended without an outcome.
    Stopped {
        reason: StopReason,
        session: Option<SessionId>,
        cost: Usd,
    },
}

/// Which agent runs: an engine is a CLI, and this trait translates to and from it.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Engine: Send + Sync {
    fn invocation(&self, spec: &RunSpec, dirs: &RunDirs) -> Invocation;

    /// Reads one line of the engine's standard output; `None` for a line that says nothing
    /// fournil keeps.
    ///
    /// # Errors
    ///
    /// A line that should hold the outcome but does not match the role's schema.
    fn read_line(&self, role: Role, line: &str) -> PortResult<Option<EngineEvent>>;
}
