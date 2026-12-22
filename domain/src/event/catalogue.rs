use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::EventId;
use crate::budget::{Amount, Unit};
use crate::lifecycle::{Next, Requester, Trigger};
use crate::outcome::{AuthorOutcome, Outcome, ReleaserOutcome, Role, SpecCheckOutcome, Verdict};
use crate::release::Release;
use crate::repo::RepoRef;
use crate::run::{Manifest, ReleaseRun, RunEnd, RunId};
use crate::ticket::{IssueNumber, TicketId, TicketState};

/// Declares the closed type and its one-to-one map to the CloudEvents `type`, so that a type
/// name is written once.
macro_rules! catalogue {
    ($($variant:ident($data:ident) = $type_name:literal,)+) => {
        /// Every event fournil records: a new one is a new variant, and every `match` on it
        /// fails to compile until it handles it.
        #[derive(Debug, Clone, PartialEq)]
        pub enum EventKind {
            $($variant($data),)+
        }

        impl EventKind {
            /// Every type name, one per variant.
            pub const TYPES: &[&str] = &[$($type_name,)+];

            /// The CloudEvents `type`: `tech.therealm.fournil.<entity>.<verb>`.
            #[must_use]
            pub fn type_name(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $type_name,)+
                }
            }

            pub(super) fn encode(&self) -> serde_json::Result<serde_json::Value> {
                match self {
                    $(Self::$variant(data) => serde_json::to_value(data),)+
                }
            }

            /// `None` for a type this version of fournil does not know.
            pub(super) fn decode(
                type_name: &str,
                data: serde_json::Value,
            ) -> Option<serde_json::Result<Self>> {
                match type_name {
                    $($type_name => Some(serde_json::from_value(data).map(Self::$variant)),)+
                    _ => None,
                }
            }
        }

        $(impl From<$data> for EventKind {
            fn from(data: $data) -> Self {
                Self::$variant(data)
            }
        })+
    };
}

catalogue! {
    TicketObserved(TicketObserved) = "tech.therealm.fournil.ticket.observed",
    TicketMoved(TicketMoved) = "tech.therealm.fournil.ticket.moved",
    TicketEscalated(TicketEscalated) = "tech.therealm.fournil.ticket.escalated",
    TicketBudgetExceeded(TicketBudgetExceeded) = "tech.therealm.fournil.ticket_budget.exceeded",
    RunStarted(RunStarted) = "tech.therealm.fournil.run.started",
    RunEnded(RunEnded) = "tech.therealm.fournil.run.ended",
    QuestionsPosted(QuestionsPosted) = "tech.therealm.fournil.questions.posted",
    ReplyReceived(ReplyReceived) = "tech.therealm.fournil.reply.received",
    BranchPushed(BranchPushed) = "tech.therealm.fournil.branch.pushed",
    PullRequestOpened(PullRequestOpened) = "tech.therealm.fournil.pull_request.opened",
    VerdictPosted(VerdictPosted) = "tech.therealm.fournil.verdict.posted",
    AutoMergeEnabled(AutoMergeEnabled) = "tech.therealm.fournil.auto_merge.enabled",
    CiRestarted(CiRestarted) = "tech.therealm.fournil.ci.restarted",
    DailyBudgetExceeded(DailyBudgetExceeded) = "tech.therealm.fournil.daily_budget.exceeded",
    MilestoneBudgetExceeded(MilestoneBudgetExceeded) = "tech.therealm.fournil.milestone_budget.exceeded",
    MilestoneClosed(MilestoneClosed) = "tech.therealm.fournil.milestone.closed",
    MilestoneStuck(MilestoneStuck) = "tech.therealm.fournil.milestone.stuck",
    ReleasePullRequestOpened(ReleasePullRequestOpened) = "tech.therealm.fournil.release_pull_request.opened",
    ReleasePublished(ReleasePublished) = "tech.therealm.fournil.release.published",
    MessagePosted(MessagePosted) = "tech.therealm.fournil.message.posted",
    MessageRead(MessageRead) = "tech.therealm.fournil.message.read",
    ConnectionExpiring(ConnectionExpiring) = "tech.therealm.fournil.connection.expiring",
}

impl EventKind {
    /// The CloudEvents `subject`: the ticket for every event about one ticket, so that its
    /// story is a filter on the subject; otherwise the milestone, the release, the day or the
    /// branch.
    #[must_use]
    pub fn subject(&self) -> String {
        match self {
            Self::TicketObserved(TicketObserved { ticket, .. })
            | Self::TicketMoved(TicketMoved { ticket, .. })
            | Self::TicketEscalated(TicketEscalated { ticket, .. })
            | Self::TicketBudgetExceeded(TicketBudgetExceeded { ticket, .. })
            | Self::RunStarted(RunStarted { ticket, .. })
            | Self::QuestionsPosted(QuestionsPosted { ticket, .. })
            | Self::ReplyReceived(ReplyReceived { ticket, .. })
            | Self::PullRequestOpened(PullRequestOpened { ticket, .. })
            | Self::VerdictPosted(VerdictPosted { ticket, .. })
            | Self::AutoMergeEnabled(AutoMergeEnabled { ticket, .. })
            | Self::CiRestarted(CiRestarted { ticket, .. })
            | Self::MessagePosted(MessagePosted { ticket, .. })
            | Self::MessageRead(MessageRead { ticket, .. }) => ticket.subject(),
            Self::RunEnded(ended) => ended.issue.map_or_else(
                || {
                    let version = ended.milestone.as_deref().unwrap_or_default();
                    format!("release/{}@{version}", ended.repository.name())
                },
                |issue| ended.repository.ticket(issue).subject(),
            ),
            Self::BranchPushed(pushed) => pushed.issue.map_or_else(
                || format!("branch/{}@{}", pushed.repository.name(), pushed.branch),
                |issue| pushed.repository.ticket(issue).subject(),
            ),
            Self::DailyBudgetExceeded(DailyBudgetExceeded { day, .. }) => {
                format!("budget/daily/{day}")
            }
            Self::MilestoneBudgetExceeded(MilestoneBudgetExceeded {
                repository,
                milestone,
                ..
            })
            | Self::MilestoneClosed(MilestoneClosed {
                repository,
                milestone,
                ..
            })
            | Self::MilestoneStuck(MilestoneStuck {
                repository,
                milestone,
                ..
            }) => format!("milestone/{}@{milestone}", repository.name()),
            Self::ReleasePullRequestOpened(ReleasePullRequestOpened {
                repository,
                version,
                ..
            })
            | Self::ReleasePublished(ReleasePublished {
                repository,
                version,
                ..
            }) => format!("release/{}@{version}", repository.name()),
            Self::ConnectionExpiring(ConnectionExpiring { connection_id, .. }) => {
                format!("connection/{connection_id}")
            }
        }
    }

    /// Whether a person must act on it: what the notifier sends.
    #[must_use]
    pub fn needs_attention(&self) -> bool {
        matches!(
            self,
            Self::QuestionsPosted(_)
                | Self::TicketEscalated(_)
                | Self::TicketBudgetExceeded(_)
                | Self::DailyBudgetExceeded(_)
                | Self::MilestoneBudgetExceeded(_)
                | Self::MilestoneStuck(_)
                | Self::ReleasePullRequestOpened(_)
                | Self::ReleasePublished(_)
                | Self::ConnectionExpiring(_)
        )
    }
}

/// A repository, as the top-level `forge` and `repository` fields of an event's data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub forge: String,
    pub repository: String,
}

impl Repository {
    /// `<forge>:<path>`, as fournil names a repository everywhere else.
    #[must_use]
    pub fn name(&self) -> String {
        format!("{}:{}", self.forge, self.repository)
    }

    #[must_use]
    pub fn repo(&self) -> RepoRef {
        RepoRef::new(&self.forge, &self.repository)
    }

    fn ticket(&self, issue: u64) -> Ticket {
        Ticket {
            forge: self.forge.clone(),
            repository: self.repository.clone(),
            issue,
        }
    }
}

impl From<&RepoRef> for Repository {
    fn from(repo: &RepoRef) -> Self {
        Self {
            forge: repo.forge.0.clone(),
            repository: repo.path.clone(),
        }
    }
}

/// A ticket, as the top-level `forge`, `repository` and `issue` fields of an event's data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ticket {
    pub forge: String,
    pub repository: String,
    pub issue: u64,
}

impl Ticket {
    #[must_use]
    pub fn subject(&self) -> String {
        format!("ticket/{}", self.id())
    }

    #[must_use]
    pub fn id(&self) -> TicketId {
        TicketId {
            repo: RepoRef::new(&self.forge, &self.repository),
            issue: IssueNumber(self.issue),
        }
    }
}

impl From<&TicketId> for Ticket {
    fn from(ticket: &TicketId) -> Self {
        Self {
            forge: ticket.repo.forge.0.clone(),
            repository: ticket.repo.path.clone(),
            issue: ticket.issue.0,
        }
    }
}

/// The version of a ticket's state: the time of the snapshot it was observed or changed in, in
/// microseconds, plus one for each move the scheduler made to it in that tick. Ticks are
/// further apart than a ticket makes moves, so it grows with every change, with no counter
/// kept anywhere.
#[must_use]
pub fn ticket_version(snapshot_taken_at: jiff::Timestamp, moves: i64) -> i64 {
    snapshot_taken_at.as_microsecond() + moves
}

/// The puller found the ticket in a state it had not seen it in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketObserved {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub version: i64,
    pub state: String,
}

impl TicketObserved {
    #[must_use]
    pub fn new(ticket: &TicketId, version: i64, state: TicketState) -> Self {
        Self {
            ticket: ticket.into(),
            version,
            state: state.as_str().to_owned(),
        }
    }
}

/// The scheduler moved the ticket's label, or let the ticket go when `to` is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketMoved {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub run_id: Option<String>,
    pub version: i64,
    pub from: String,
    pub trigger: String,
    pub to: Option<String>,
}

impl TicketMoved {
    #[must_use]
    pub fn new(
        ticket: &TicketId,
        run: Option<&RunId>,
        version: i64,
        from: TicketState,
        trigger: Trigger,
        to: Next,
    ) -> Self {
        Self {
            ticket: ticket.into(),
            run_id: run.map(|r| r.0.clone()),
            version,
            from: from.as_str().to_owned(),
            trigger: trigger_name(trigger).to_owned(),
            to: match to {
                Next::To(state) => Some(state.as_str().to_owned()),
                Next::Untracked => None,
            },
        }
    }
}

/// What made a ticket move. The details a trigger carries show in where the ticket went.
fn trigger_name(trigger: Trigger) -> &'static str {
    match trigger {
        Trigger::MarkedReady => "marked_ready",
        Trigger::Unlabelled => "unlabelled",
        Trigger::IssueClosed => "issue_closed",
        Trigger::SpecCheckStarted => "spec_check_started",
        Trigger::SpecQuestions => "spec_questions",
        Trigger::SpecPassed { .. } => "spec_passed",
        Trigger::PrerequisitesMet => "prerequisites_met",
        Trigger::DependencyUnsatisfiable => "dependency_unsatisfiable",
        Trigger::SlotFree => "slot_free",
        Trigger::TrustedReply { .. } => "trusted_reply",
        Trigger::AuthorQuestions => "author_questions",
        Trigger::AuthorDone => "author_done",
        Trigger::NothingToDo => "nothing_to_do",
        Trigger::AuthorFlaky => "author_flaky",
        Trigger::AuthorFailed { .. } => "author_failed",
        Trigger::BudgetSpent => "budget_spent",
        Trigger::PullRequestOpened => "pull_request_opened",
        Trigger::RebaseConflict { .. } => "rebase_conflict",
        Trigger::CiGreen => "ci_green",
        Trigger::CiRed { .. } => "ci_red",
        Trigger::CiTimedOut => "ci_timed_out",
        Trigger::ChangesRequested {
            by: Requester::Reviewer,
            ..
        } => "changes_requested_by_reviewer",
        Trigger::ChangesRequested {
            by: Requester::Person,
            ..
        } => "changes_requested_by_person",
        Trigger::Approved { .. } => "approved",
        Trigger::ReviewerNeedsHuman => "reviewer_needs_human",
        Trigger::RebasedCleanly => "rebased_cleanly",
        Trigger::MergeConflict { .. } => "merge_conflict",
        Trigger::SensitivePathTouched => "sensitive_path_touched",
        Trigger::ProfileLabelsConflict => "profile_labels_conflict",
        Trigger::UnknownProfile => "unknown_profile",
        Trigger::ModelUnavailable => "model_unavailable",
        Trigger::ModelUnpriced => "model_unpriced",
    }
}

/// The ticket was handed to a person, who alone can set it `ready` again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketEscalated {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub run_id: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketBudgetExceeded {
    #[serde(flatten)]
    pub ticket: Ticket,
    #[serde(flatten)]
    pub spending: Spending,
}

/// What a budget or a cap counted, against its limit, in its unit: dollars with a fraction,
/// tokens whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spending {
    /// `usd` in an event written before budgets counted tokens.
    #[serde(default)]
    pub unit: Unit,
    #[serde(alias = "spentUsd")]
    pub spent: serde_json::Number,
    #[serde(alias = "limitUsd")]
    pub limit: serde_json::Number,
}

impl Spending {
    /// # Panics
    ///
    /// When the two amounts are in different units.
    #[must_use]
    pub fn new(spent: Amount, limit: Amount) -> Self {
        assert_eq!(
            spent.unit(),
            limit.unit(),
            "{spent} and {limit} are in different units"
        );
        Self {
            unit: limit.unit(),
            spent: spent.number(),
            limit: limit.number(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStarted {
    #[serde(flatten)]
    pub ticket: Ticket,
    /// The workspace the run is charged to. Absent from an event written before workspaces.
    #[serde(default)]
    pub workspace_id: Option<Uuid>,
    pub run_id: String,
    pub role: String,
    pub model: String,
    /// The commit the run started from, which holds the skills it loads.
    pub base: String,
    pub resumed_session: Option<String>,
    /// The profile whose budget the run counts against, `null` for the workspace defaults.
    /// Absent from an event written before profiles.
    #[serde(default)]
    pub profile: Option<String>,
    /// The issue's title as the run started. Absent from an event written before titles.
    #[serde(default)]
    pub title: Option<String>,
}

/// An agent run is over, with what it spent: a ticket's, `issue` set, or a releaser's, whose
/// milestone is the version it releases.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunEnded {
    #[serde(flatten)]
    pub repository: Repository,
    pub issue: Option<u64>,
    /// The workspace the run was charged to, or whose releaser it ran. Absent from an event
    /// written before workspaces.
    #[serde(default)]
    pub workspace_id: Option<Uuid>,
    pub run_id: String,
    pub role: String,
    pub milestone: Option<String>,
    /// `finished`, `budget_spent`, `cancelled`, `crashed`, or `interrupted` for a run that
    /// died with fournil.
    pub end: String,
    /// The outcome's name when `end` is `finished`.
    pub outcome: Option<String>,
    /// `null` when the run's model has no price: its cost is `n/a`.
    pub cost_usd: Option<f64>,
    /// Every token the run's model read or wrote. Absent from an event written before tokens
    /// were counted.
    #[serde(default)]
    pub tokens: u64,
    /// Whether `costUsd` and `tokens` are all the run used: a run that died with fournil
    /// records only what the model gateway had counted when its manifest was last saved.
    pub cost_complete: bool,
    pub started_at: jiff::Timestamp,
    pub ended_at: Option<jiff::Timestamp>,
}

impl RunEnded {
    /// The end of a ticket's `run`, which is no longer active: a manifest with no end is then
    /// a run that died with fournil.
    #[must_use]
    pub fn new(run: &Manifest) -> Self {
        let (end, outcome) = end_names(run.end.as_ref());
        Self {
            repository: (&run.ticket.repo).into(),
            issue: Some(run.ticket.issue.0),
            workspace_id: run.charge.as_ref().map(|c| c.workspace),
            run_id: run.run.0.clone(),
            role: role_name(run.role).to_owned(),
            milestone: run.milestone.clone(),
            end: end.to_owned(),
            outcome: outcome.map(str::to_owned),
            cost_usd: run.usage.cost.map(|c| c.0),
            tokens: run.usage.tokens.0,
            cost_complete: cost_complete(run.end.as_ref()),
            started_at: run.started_at,
            ended_at: run.ended_at,
        }
    }

    #[must_use]
    pub fn release(release: &Release, id: &RunId, workspace: Uuid, run: &ReleaseRun) -> Self {
        let (end, outcome) = end_names(Some(&run.end));
        Self {
            repository: (&release.repo).into(),
            issue: None,
            workspace_id: Some(workspace),
            run_id: id.0.clone(),
            role: role_name(Role::Releaser).to_owned(),
            milestone: Some(release.version.to_string()),
            end: end.to_owned(),
            outcome: outcome.map(str::to_owned),
            cost_usd: run.usage.cost.map(|c| c.0),
            tokens: run.usage.tokens.0,
            cost_complete: cost_complete(Some(&run.end)),
            started_at: run.started_at,
            ended_at: Some(run.ended_at),
        }
    }
}

fn end_names(end: Option<&RunEnd>) -> (&'static str, Option<&'static str>) {
    match end {
        Some(RunEnd::Finished { outcome }) => ("finished", Some(outcome_name(outcome))),
        Some(RunEnd::BudgetSpent) => ("budget_spent", None),
        Some(RunEnd::Cancelled) => ("cancelled", None),
        Some(RunEnd::Crashed { .. }) => ("crashed", None),
        None => ("interrupted", None),
    }
}

fn cost_complete(end: Option<&RunEnd>) -> bool {
    end.is_some()
}

#[must_use]
pub fn role_name(role: Role) -> &'static str {
    match role {
        Role::SpecCheck => "spec_check",
        Role::Author => "author",
        Role::Reviewer => "reviewer",
        Role::Releaser => "releaser",
    }
}

/// An agent's questions were posted on the issue, for its author to answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionsPosted {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub run_id: String,
    pub questions: Vec<String>,
}

/// A trusted reply to the questions, which resumed the run `run_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyReceived {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub run_id: String,
    /// The login of the reply's author.
    pub from: String,
}

/// The publisher pushed a ticket's branch, `issue` set, or a release's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchPushed {
    #[serde(flatten)]
    pub repository: Repository,
    pub issue: Option<u64>,
    pub run_id: Option<String>,
    pub branch: String,
    pub tip: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestOpened {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub run_id: String,
    pub pull_request: u64,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerdictPosted {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub pull_request: u64,
    /// `approve`, `request_changes` or `needs_human`.
    pub verdict: String,
}

#[must_use]
pub fn verdict_name(verdict: &Verdict) -> &'static str {
    match verdict {
        Verdict::Approve => "approve",
        Verdict::RequestChanges { .. } => "request_changes",
        Verdict::NeedsHuman { .. } => "needs_human",
    }
}

#[must_use]
pub fn outcome_name(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::SpecCheck(SpecCheckOutcome::Ready) => "ready",
        Outcome::SpecCheck(SpecCheckOutcome::NeedsInput { .. })
        | Outcome::Author(AuthorOutcome::NeedsInput { .. }) => "needs_input",
        Outcome::Author(AuthorOutcome::Done { .. })
        | Outcome::Releaser(ReleaserOutcome::Done { .. }) => "done",
        Outcome::Author(AuthorOutcome::NothingToDo { .. }) => "nothing_to_do",
        Outcome::Author(AuthorOutcome::Flaky { .. }) => "flaky",
        Outcome::Author(AuthorOutcome::Failed { .. })
        | Outcome::Releaser(ReleaserOutcome::Failed { .. }) => "failed",
        Outcome::Reviewer(verdict) => verdict_name(verdict),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMergeEnabled {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub pull_request: u64,
}

/// The pull request's CI was run again as it is, the author having found the failure was not
/// the change's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiRestarted {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub pull_request: u64,
}

/// A workspace's forge connection expires within `days` days: someone must give it a new
/// credential before then, or its repositories stop being read. Never the credential itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionExpiring {
    pub workspace_id: Uuid,
    /// As the workspace was named when the warning was given.
    pub workspace_slug: String,
    pub connection_id: Uuid,
    pub connection_name: String,
    /// The forge's web address.
    pub forge_url: String,
    /// The account the credential acts as.
    pub account: String,
    pub expires_at: jiff::Timestamp,
    /// 14, then 3.
    pub days: u8,
}

/// The day's runs, in UTC, spent the daily cap: no run starts until midnight.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyBudgetExceeded {
    pub day: jiff::civil::Date,
    /// The profile whose cap it is; absent for the workspace's defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(flatten)]
    pub spending: Spending,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneBudgetExceeded {
    #[serde(flatten)]
    pub repository: Repository,
    pub milestone: String,
    /// The profile whose cap it is; absent for the workspace's defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(flatten)]
    pub spending: Spending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneClosed {
    #[serde(flatten)]
    pub repository: Repository,
    pub milestone: String,
}

/// A milestone closed with open issues, which is not released, a release that cannot go on,
/// or a milestone that another repository's tickets have waited on too long.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneStuck {
    #[serde(flatten)]
    pub repository: Repository,
    pub milestone: String,
    pub reason: String,
}

/// The release pull request is open, for a person to merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePullRequestOpened {
    #[serde(flatten)]
    pub repository: Repository,
    pub version: String,
    pub run_id: String,
    pub pull_request: u64,
    pub url: String,
    /// How the note in its body was written; absent from the events of a fournil that did not
    /// record it.
    pub note: Option<ReleaseNoteSource>,
}

/// Where the note a release pull request opened with comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum ReleaseNoteSource {
    /// The releaser's note, checked against the release's pull requests.
    Releaser,
    /// The pull requests by title, the releaser's note set aside for `reason`.
    Titles { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePublished {
    #[serde(flatten)]
    pub repository: Repository,
    pub version: String,
    pub url: String,
}

/// An agent shared a fact with the other tickets of its project, in its workspace, through the
/// broker. The text is the agent's own words: data for whoever reads it, never an instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagePosted {
    #[serde(flatten)]
    pub ticket: Ticket,
    /// The workspace the posting run was charged to. Absent from a message posted before
    /// workspaces, which no run receives.
    #[serde(default)]
    pub workspace_id: Option<Uuid>,
    pub project: String,
    pub run_id: String,
    pub role: String,
    pub milestone: Option<String>,
    pub text: String,
}

/// The broker handed a run of the ticket the messages whose `message.posted` events have these
/// ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageRead {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub project: String,
    pub run_id: String,
    pub role: String,
    pub message_ids: Vec<EventId>,
}
