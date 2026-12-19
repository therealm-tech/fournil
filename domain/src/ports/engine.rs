use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::PortResult;
use crate::budget::Usage;
use crate::outcome::{Outcome, Role};
use crate::ports::broker::BrokerAccess;
use crate::run::{Model, ReleaseSpec, RunDirs, RunSpec, SessionId};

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
    /// What the run used so far, all of it: the runner stops a run once it spends its budget.
    Used {
        usage: Usage,
    },
    /// `usage` is all the run used.
    Finished {
        outcome: Outcome,
        session: SessionId,
        usage: Usage,
    },
    /// The engine ended without an outcome; `usage` is all the run used.
    Stopped {
        reason: StopReason,
        session: Option<SessionId>,
        usage: Usage,
    },
}

/// Which agent runs: an engine is a CLI, and this trait translates to and from it.
// mockall's matchers take each argument by reference, so `Option<&BrokerAccess>` becomes
// `&Option<&BrokerAccess>` in the generated mock.
#[cfg_attr(any(test, feature = "mock"), allow(clippy::ref_option_ref))]
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Engine: Send + Sync {
    /// The process to start for `spec`, reaching the broker through `broker` when the run
    /// has access to it.
    // mockall cannot mock a reference nested in an `Option` without a named lifetime.
    #[allow(clippy::needless_lifetimes)]
    fn invocation<'a>(
        &self,
        spec: &RunSpec,
        dirs: &RunDirs,
        broker: Option<&'a BrokerAccess>,
    ) -> Invocation;

    /// The releaser's invocation, in a workspace on the default branch, its engine state in
    /// `engine_state`.
    fn release_invocation(&self, spec: &ReleaseSpec, engine_state: &Path) -> Invocation;

    /// Whether `model` has a price, so that the run's usage has a cost: a dollar budget
    /// refuses a model without one.
    fn priced(&self, model: &Model) -> bool;

    /// Reads one line of the engine's standard output; `None` for a line that says nothing
    /// fournil keeps.
    ///
    /// # Errors
    ///
    /// A line that should hold the outcome but does not match the role's schema.
    fn read_line(&self, role: Role, line: &str) -> PortResult<Option<EngineEvent>>;
}
