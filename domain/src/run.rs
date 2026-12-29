use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::budget::Usage;
use crate::outcome::{Outcome, ReviewComment, Role};
use crate::ports::broker::BrokerAccess;
use crate::ports::forge::CiFailure;
use crate::ports::gateway::GatewayAccess;
use crate::repo::RepoRef;
use crate::secret::Secret;
use crate::ticket::{Comment, TicketId};
use crate::tools::Tooling;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(pub String);

impl RunId {
    /// A new, time-ordered run id.
    #[must_use]
    pub fn generate() -> Self {
        Self(uuid::Uuid::now_v7().to_string())
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An engine's conversation, which a later run of the same ticket resumes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Model(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommitId(pub String);

impl fmt::Display for CommitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An amount in US dollars, as the engines estimate it from the model's price.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Usd(pub f64);

impl fmt::Display for Usd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${:.2}", self.0)
    }
}

impl std::ops::Add for Usd {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl std::ops::Sub for Usd {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
}

impl std::iter::Sum for Usd {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::default(), |a, b| a + b)
    }
}

/// What a model's tokens cost, in US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    /// A write to the five-minute cache.
    pub cache_write: f64,
}

/// The rates that apply once a request reads more than `above` tokens, its cache included.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tier {
    pub above: u64,
    pub rates: Rates,
}

/// A model's prices: its rates, and the tiers a long request moves to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prices {
    pub rates: Rates,
    pub tiers: Vec<Tier>,
}

impl Prices {
    /// One input and one output rate, a cache hit and a cache write costing what a fresh input
    /// does: an upper bound when the provider declares no cache rates.
    #[must_use]
    pub fn flat(input: f64, output: f64) -> Self {
        Self {
            rates: Rates {
                input,
                output,
                cache_read: input,
                cache_write: input,
            },
            tiers: Vec::new(),
        }
    }

    /// The rates of a request that reads `input` tokens, its cache included.
    #[must_use]
    pub fn rates(&self, input: u64) -> Rates {
        self.tiers
            .iter()
            .filter(|tier| input > tier.above)
            .max_by_key(|tier| tier.above)
            .map_or(self.rates, |tier| tier.rates)
    }
}

/// How fournil reaches a run's model. The credential is opened from its workspace's provider
/// when the run starts, and sealed at once to the model gateway's own key, in the run's lease:
/// the run reaches its model through the gateway, with a token of its own.
#[derive(Debug, Clone, PartialEq)]
pub enum ModelAccess {
    AnthropicApiKey(Secret),
    /// A Claude subscription's OAuth token.
    ClaudeSubscription(Secret),
    /// An endpoint speaking the API of `OpenAI`.
    OpenaiCompatible {
        base_url: String,
        key: Option<Secret>,
    },
}

/// How a run's engine speaks to its model, behind the gateway: nothing of the credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ModelApi {
    Anthropic,
    /// Anthropic's, as a Claude subscription is served.
    ClaudeSubscription,
    Openai,
}

impl ModelAccess {
    #[must_use]
    pub fn api(&self) -> ModelApi {
        match self {
            Self::AnthropicApiKey(_) => ModelApi::Anthropic,
            Self::ClaudeSubscription(_) => ModelApi::ClaudeSubscription,
            Self::OpenaiCompatible { .. } => ModelApi::Openai,
        }
    }
}

/// A model and the credential that opens it, which goes no further than the gateway's lease.
#[derive(Debug, Clone, PartialEq)]
pub struct RunModel {
    /// As its provider names it, a thinking level such as `:high` possibly after it.
    pub id: Model,
    pub access: ModelAccess,
    /// `None` for a model without a price, whose usage has no cost: a budget cannot bound it.
    pub prices: Option<Prices>,
}

impl RunModel {
    /// Whether what the run uses has a cost.
    #[must_use]
    pub fn priced(&self) -> bool {
        self.prices.is_some()
    }

    /// The model as its run reaches it, through `gateway`.
    #[must_use]
    pub fn leased(&self, gateway: GatewayAccess) -> LeasedModel {
        LeasedModel {
            id: self.id.clone(),
            api: self.access.api(),
            prices: self.prices.clone(),
            gateway,
        }
    }
}

/// The model a run works with, reached with the run's own token: no credential of its provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeasedModel {
    /// As its provider names it, a thinking level such as `:high` possibly after it.
    pub id: Model,
    pub api: ModelApi,
    pub prices: Option<Prices>,
    pub gateway: GatewayAccess,
}

/// What a run counts against: its workspace's defaults or one of its profiles, and the budget
/// that one picked.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Charge {
    pub workspace: uuid::Uuid,
    /// `None` for the defaults.
    pub profile: Option<String>,
    /// The budget whose day the run counts in, `None` when it runs without one.
    pub budget: Option<uuid::Uuid>,
}

/// The model a run works with and the most it may spend.
#[derive(Debug, Clone, PartialEq)]
pub struct Allotment {
    pub model: LeasedModel,
    /// `None` for no limit.
    pub budget: Option<Usd>,
}

/// How to reach a repository with git, on the operator side only: it never enters a sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRemote {
    pub url: String,
    pub username: String,
    #[serde(skip, default = "Secret::left_out")]
    pub token: Secret,
}

impl GitRemote {
    /// The settings a git command that reaches the remote starts with: `helper`, a shell function
    /// that prints the credential, answers for the remote's own host alone, whatever that host
    /// redirects git to.
    #[must_use]
    pub fn credential_args(&self, helper: &str) -> [String; 4] {
        let scope = self.origin().map_or_else(String::new, |o| format!("{o}."));
        [
            "-c".to_owned(),
            "credential.helper=".to_owned(),
            "-c".to_owned(),
            format!("credential.{scope}helper={helper}"),
        ]
    }

    /// What `GIT_ALLOW_PROTOCOL` holds for a remote served over HTTPS: a redirection sends git
    /// nowhere else.
    #[must_use]
    pub fn allowed_protocols(&self) -> Option<&'static str> {
        self.url.starts_with("https://").then_some("https")
    }

    fn origin(&self) -> Option<&str> {
        let host = self.url.find("://")? + "://".len();
        let end = self.url[host..]
            .find('/')
            .map_or(self.url.len(), |i| host + i);
        Some(&self.url[..end])
    }
}

/// The ticket's repository, which the run works in and whose commits it bundles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetSpec {
    pub repo: RepoRef,
    pub remote: GitRemote,
    /// The commit the change builds on; the run's bundle holds the commits on top of it.
    pub base: CommitId,
    /// What to check out: the base commit for a first run, `fournil/<issue>` to continue one.
    pub checkout: String,
}

/// A repository the agent may read: another one of the ticket's projects, managed or context. The runner updates its mirror to `head` before the run and lists it in the
/// workspace's catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorSpec {
    pub repo: RepoRef,
    pub remote: GitRemote,
    pub head: CommitId,
    pub default_branch: String,
    pub description: Option<String>,
}

/// The workspace a run starts in. Its skills, `AGENTS.md` and `mise.toml` come from the
/// target alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSpec {
    pub target: TargetSpec,
    pub mirrors: Vec<MirrorSpec>,
}

/// What a ticket says, as the agent reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketText {
    pub title: String,
    pub body: String,
}

/// Why the author's session is resumed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "feedback", rename_all = "snake_case")]
pub enum Feedback {
    /// Trusted replies to the questions the session asked.
    Answers {
        replies: Vec<Comment>,
    },
    CiFailed {
        failures: Vec<CiFailure>,
    },
    /// From the reviewer or from a person on the pull request.
    ChangesRequested {
        comments: Vec<ReviewComment>,
        /// Why the last run asked for these changes ended without an answer to them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stopped: Option<String>,
    },
    RebaseConflict {
        files: Vec<String>,
    },
    /// The previous attempt ended with `failed`.
    Retry {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "input", rename_all = "snake_case")]
pub enum RunInput {
    /// A spec check or a first author run.
    Ticket(TicketText),
    /// A session resumed, for the spec check or the author.
    FollowUp(Feedback),
    /// A conversation started over, whose session read what this run may not: what sends the
    /// ticket back comes with it.
    Restart {
        ticket: TicketText,
        /// Those `feedback` answers, if it does.
        questions: Vec<String>,
        feedback: Feedback,
    },
    /// A reviewer run, on the base commit.
    Review {
        ticket: TicketText,
        /// The commit of the ticket's branch `diff` leads to.
        head: CommitId,
        diff: String,
    },
}

/// Everything a runner needs to start a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSpec {
    pub run: RunId,
    pub ticket: TicketId,
    pub role: Role,
    pub model: LeasedModel,
    /// The most this run may spend: what is left of the ticket's amount or of the day's,
    /// whichever is less. `None` for no limit.
    pub budget: Option<Usd>,
    /// What the run counts against, which the manifest records.
    pub charge: Charge,
    pub resume: Option<SessionId>,
    pub workspace: WorkspaceSpec,
    pub input: RunInput,
    /// The projects whose tickets the run shares facts with through the broker: those of its
    /// ticket for an author, none for the other roles.
    #[serde(default)]
    pub broker_projects: Vec<String>,
    /// How it reaches the broker, when it has such projects.
    #[serde(default)]
    pub broker: Option<BrokerAccess>,
    /// What its agent's commands run in, for a role that runs some.
    #[serde(default)]
    pub tooling: Tooling,
}

impl RunSpec {
    /// Every credential the spec holds, which its serialized form leaves out: whoever keeps one
    /// seals them, then puts them back in this order.
    pub fn secrets_mut(&mut self) -> Vec<&mut Secret> {
        let WorkspaceSpec { target, mirrors } = &mut self.workspace;
        [&mut self.model.gateway.token, &mut target.remote.token]
            .into_iter()
            .chain(mirrors.iter_mut().map(|mirror| &mut mirror.remote.token))
            .chain(self.broker.iter_mut().map(|broker| &mut broker.token))
            .collect()
    }
}

/// The commits an author run produced, as a git bundle in the artifact store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    pub base: CommitId,
    pub tip: CommitId,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "end", rename_all = "snake_case")]
pub enum RunEnd {
    Finished {
        outcome: Outcome,
    },
    /// The run's budget was spent before the engine gave an outcome.
    BudgetSpent,
    Cancelled,
    /// It was stopped because its workspace no longer reached the ticket's repository.
    ConnectionUnusable,
    /// It was stopped for going past the longest its quota lets a run last.
    TimedOut,
    /// The engine stopped with no outcome.
    Crashed {
        reason: String,
    },
    /// Its tools container did not start or could not be prepared: its engine never started.
    ToolsUnavailable {
        reason: String,
    },
}

/// The record of a run in the artifact store, written when it starts and when it ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub run: RunId,
    pub ticket: TicketId,
    pub role: Role,
    /// The run spec's charge: what the daily cap adds up, and the workspace whose
    /// deletion erases the run. None in a manifest written before workspaces.
    #[serde(default)]
    pub charge: Option<Charge>,
    pub model: Model,
    pub base: CommitId,
    /// The commit of each mirror the run could read.
    pub mirrors: Vec<MirrorHead>,
    pub session: Option<SessionId>,
    /// Its `cost` field alone in a manifest written before tokens were counted.
    #[serde(flatten)]
    pub usage: Usage,
    pub started_at: jiff::Timestamp,
    pub ended_at: Option<jiff::Timestamp>,
    /// `None` while the run is going, or when it died with fournil.
    pub end: Option<RunEnd>,
    /// Set once an author run ended with `done`.
    pub bundle: Option<Bundle>,
    /// The commit a reviewer run judges, the only one its verdict holds for. None for another
    /// role, or in a manifest written before it was recorded.
    #[serde(default)]
    pub reviewed: Option<CommitId>,
    /// The projects whose messages the run could read.
    #[serde(default)]
    pub broker_projects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorHead {
    pub repo: RepoRef,
    pub head: CommitId,
}

/// The local directories of a run, as the runner lays them out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunDirs {
    /// The repository checkout the engine works in.
    pub workspace: PathBuf,
    /// The engine's own state, its session transcript included.
    pub engine_state: PathBuf,
    /// The mirrors, read-only, with the catalogue of the repositories they hold.
    pub mirrors: PathBuf,
    /// The program that takes the engine's commands to the run's tools container, as a shell
    /// takes them; the engine's own shell when `None`.
    pub shell: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_run_ids_sort_in_creation_order() {
        let first = RunId::generate();

        let second = RunId::generate();

        assert!(first < second);
    }

    #[test]
    fn costs_add_up() {
        let costs = [Usd(0.5), Usd(1.25), Usd(0.25)];

        let total: Usd = costs.into_iter().sum();

        assert!((total.0 - 2.0).abs() < f64::EPSILON);
    }

    fn remote(url: &str) -> GitRemote {
        GitRemote {
            url: url.into(),
            username: "oauth2".into(),
            token: Secret::new("t"),
        }
    }

    #[test]
    fn answers_for_the_credential_of_the_remote_s_own_host_alone() {
        let remote = remote("https://gitlab.corp.example:8443/g/p.git");

        let args = remote.credential_args("!f");

        assert_eq!(
            args[3],
            "credential.https://gitlab.corp.example:8443.helper=!f"
        );
        assert_eq!(remote.allowed_protocols(), Some("https"));
    }
}
