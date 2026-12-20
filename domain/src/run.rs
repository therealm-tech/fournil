use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::budget::{Amount, Usage};
use crate::outcome::{Outcome, ReleaserOutcome, ReviewComment, Role};
use crate::ports::forge::{CiFailure, MergedPullRequest};
use crate::release::{ReleaseNote, Version};
use crate::repo::RepoRef;
use crate::secret::Secret;
use crate::ticket::{Comment, TicketId};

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
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    /// A write to the five-minute cache.
    pub cache_write: f64,
}

/// The rates that apply once a request reads more than `above` tokens, its cache included.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tier {
    pub above: u64,
    pub rates: Rates,
}

/// A model's prices: its rates, and the tiers a long request moves to.
#[derive(Debug, Clone, PartialEq)]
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
/// when the run starts, and lives in fournil's memory only: the run reaches its model through
/// fournil's model gateway, with a token of its own.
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

/// The model a run works with.
#[derive(Debug, Clone, PartialEq)]
pub struct RunModel {
    /// As its provider names it, a thinking level such as `:high` possibly after it.
    pub id: Model,
    pub access: ModelAccess,
    /// `None` for a model without a price, whose usage has no cost: a dollar budget cannot
    /// bound it.
    pub prices: Option<Prices>,
}

impl RunModel {
    /// Whether what the run uses has a cost.
    #[must_use]
    pub fn priced(&self) -> bool {
        self.prices.is_some()
    }
}

/// The budget a run counts against: its workspace's defaults, or one of its profiles.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Charge {
    pub workspace: uuid::Uuid,
    /// `None` for the defaults.
    pub profile: Option<String>,
}

/// The model a run works with and the most it may spend.
#[derive(Debug, Clone, PartialEq)]
pub struct Allotment {
    pub model: RunModel,
    pub budget: Amount,
}

/// What a release run works with: the defaults' releaser of the workspace holding the
/// repository.
#[derive(Debug, Clone, PartialEq)]
pub struct Releaser {
    pub allotment: Allotment,
    pub workspace: uuid::Uuid,
}

/// How to reach a repository with git, on the operator side only: it never enters a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRemote {
    pub url: String,
    pub username: String,
    pub token: Secret,
}

/// The ticket's repository, which the run works in and whose commits it bundles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSpec {
    pub repo: RepoRef,
    pub remote: GitRemote,
    /// The commit the change builds on; the run's bundle holds the commits on top of it.
    pub base: CommitId,
    /// What to check out: the base commit for a first run, `fournil/<issue>` to continue one.
    pub checkout: String,
}

/// A repository the agent may read: another managed repository of the project, or its
/// context. The runner updates its mirror to `head` before the run and lists it in the
/// workspace's catalogue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorSpec {
    pub repo: RepoRef,
    pub remote: GitRemote,
    pub head: CommitId,
    pub default_branch: String,
    pub description: Option<String>,
}

/// The workspace a run starts in. Its skills, `AGENTS.md` and `mise.toml` come from the
/// target alone.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// A reviewer run, on the base commit.
    Review { ticket: TicketText, diff: String },
}

/// Everything a runner needs to start a run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSpec {
    pub run: RunId,
    pub ticket: TicketId,
    pub role: Role,
    /// The title of the ticket's milestone, which the manifest records for its spending cap.
    pub milestone: Option<String>,
    pub model: RunModel,
    /// The most this run may spend: what is left of the ticket's budget, in its unit.
    pub budget: Amount,
    /// The budget the run counts against, which the manifest records for the daily and
    /// per-milestone caps.
    pub charge: Charge,
    pub resume: Option<SessionId>,
    pub workspace: WorkspaceSpec,
    pub input: RunInput,
    /// The project whose broker the run may use: set for an author run of a project that has
    /// one.
    pub broker_project: Option<String>,
}

/// A release run: the releaser makes the release commit of `version` and writes its note. The
/// workspace is on the default branch, named by `target.checkout`, at `target.base`, its
/// `origin` a remote it fetches with no credential and where `origin/HEAD` and the default
/// branch both point at `target.base`, the forge's tags included; `mise install` runs first, as
/// before an author run. The run's bundle holds the release commit, any tag left out.
#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseSpec {
    pub run: RunId,
    pub target: TargetSpec,
    pub version: Version,
    pub model: RunModel,
    pub budget: Amount,
    /// The workspace the release belongs to, which its manifest records.
    pub workspace: uuid::Uuid,
    /// The pull requests merged since the previous release, which the note covers.
    pub pull_requests: Vec<MergedPullRequest>,
}

/// A release run whose engine started: how it ended and what it spent, and its commit, as a
/// bundle in the artifact store, once the releaser is done.
#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseRun {
    pub end: RunEnd,
    /// Set once the releaser ended with `done` and its commit is bundled.
    pub bundle: Option<Bundle>,
    pub usage: Usage,
    pub started_at: jiff::Timestamp,
    pub ended_at: jiff::Timestamp,
}

impl ReleaseRun {
    /// The commit and the note, not yet checked, of a releaser that is done.
    #[must_use]
    pub fn released(&self) -> Option<(&Bundle, &ReleaseNote)> {
        match (&self.end, &self.bundle) {
            (
                RunEnd::Finished {
                    outcome: Outcome::Releaser(ReleaserOutcome::Done { note }),
                },
                Some(bundle),
            ) => Some((bundle, note)),
            _ => None,
        }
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
    /// The engine stopped with no outcome.
    Crashed {
        reason: String,
    },
}

/// The record of a release run in the artifact store, written before its engine starts: the
/// workspace it belongs to, whose purge erases it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub run: RunId,
    pub repo: RepoRef,
    pub version: Version,
    pub workspace: uuid::Uuid,
    pub started_at: jiff::Timestamp,
}

/// The record of a run in the artifact store, written when it starts and when it ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub run: RunId,
    pub ticket: TicketId,
    pub role: Role,
    /// The run spec's milestone: what the per-milestone cap adds up.
    #[serde(default)]
    pub milestone: Option<String>,
    /// The run spec's charge: what the daily and per-milestone caps add up, and the workspace
    /// whose deletion erases the run. None in a manifest written before workspaces.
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
    /// The engine's own state, its session transcript included, inside the artifact store.
    pub engine_state: PathBuf,
    /// The mirrors, read-only, with the catalogue of the repositories they hold.
    pub mirrors: PathBuf,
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
}
