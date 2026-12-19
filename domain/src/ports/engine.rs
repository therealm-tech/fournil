use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::PortResult;
use crate::outcome::{Outcome, Role};
use crate::ports::broker::BrokerAccess;
use crate::ports::gateway::GatewayAccess;
use crate::run::{ReleaseSpec, RunDirs, RunSpec, SessionId};
use crate::secret::Secret;

/// The process a runner starts for an engine. The runner starts it with an emptied
/// environment: `env` and `secret_env` are all the engine gets, beside what the operator
/// passes through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// The run's credentials: its model's and its broker token. They live in the engine's
    /// environment only, never in a file, and nothing prints them.
    pub secret_env: Vec<(String, Secret)>,
    pub stdin: Option<String>,
    /// Files the runner writes before it starts the engine, each path relative to the run's
    /// engine state.
    pub files: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum StopReason {
    BudgetSpent,
    Error(String),
}

/// What an engine reports while it runs, read from its output stream. What the run used is
/// not among it: the agent's commands can write to that stream, so the model gateway counts
/// the usage.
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
    },
    /// The engine ended without an outcome.
    Stopped {
        reason: StopReason,
        session: Option<SessionId>,
    },
}

/// Reads one run's output stream, a line at a time, remembering what earlier lines said: the
/// last message of the agent.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait StreamReader: Send {
    /// `None` for a line that says nothing fournil keeps.
    ///
    /// # Errors
    ///
    /// A line that should hold the outcome but does not match the role's schema.
    fn read_line(&mut self, line: &str) -> PortResult<Option<EngineEvent>>;
}

/// Which agent runs: an engine is a CLI, and this trait translates to and from it.
// mockall's matchers take each argument by reference, so `Option<&BrokerAccess>` becomes
// `&Option<&BrokerAccess>` in the generated mock.
#[cfg_attr(any(test, feature = "mock"), allow(clippy::ref_option_ref))]
#[cfg_attr(
    any(test, feature = "mock"),
    mockall::automock(type Reader = MockStreamReader;)
)]
pub trait Engine: Send + Sync {
    type Reader: StreamReader;

    /// The process to start for `spec`, reaching its model through `gateway`, and the broker
    /// through `broker` when the run has access to it.
    // mockall cannot mock a reference nested in an `Option` without a named lifetime.
    #[allow(clippy::needless_lifetimes)]
    fn invocation<'a>(
        &self,
        spec: &RunSpec,
        dirs: &RunDirs,
        gateway: &GatewayAccess,
        broker: Option<&'a BrokerAccess>,
    ) -> Invocation;

    /// The releaser's invocation, in a workspace on the default branch, its engine state in
    /// `engine_state`, reaching its model through `gateway`.
    fn release_invocation(
        &self,
        spec: &ReleaseSpec,
        engine_state: &Path,
        gateway: &GatewayAccess,
    ) -> Invocation;

    /// Whether the file at `path`, relative to a run's engine state, is part of `session`. A
    /// run that resumes the session is given these files alone: never one the engine loads as
    /// configuration or code, which the agent of an earlier run could have written.
    fn holds_session(&self, path: &Path, session: &SessionId) -> bool;

    /// The reader of one run of `role` on `model`.
    fn reader(&self, role: Role) -> Self::Reader;
}
