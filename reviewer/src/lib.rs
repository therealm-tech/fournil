//! Runs the reviewer role on a pull request, in a fresh session on the base branch with the
//! diff as input, and reads its verdict for the publisher to post.

use std::sync::Arc;

use domain::budget::Amount;
use domain::config::RoleConfig;
use domain::outcome::{Outcome, Role, Verdict};
use domain::ports::PortResult;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, PullRequest, Releases, Repositories};
use domain::ports::runner::Runner;
use domain::run::{
    GitRemote, Manifest, MirrorSpec, RunEnd, RunId, RunInput, RunSpec, TargetSpec, TicketText,
    WorkspaceSpec,
};
use domain::ticket::Issue;
use publisher::{Changes, Publisher};
use tracing::info;

/// Where a review run stands, read from its manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Review {
    Running,
    Verdict(Verdict),
    /// The run ended with no verdict: crashed, cancelled or out of budget.
    NoVerdict {
        reason: String,
    },
}

pub struct Reviewer<F, A, E, R> {
    publisher: Arc<Publisher<F, A, E>>,
    runner: R,
    role: RoleConfig,
}

impl<F, A, E, R> Reviewer<F, A, E, R>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
    R: Runner,
{
    pub fn new(publisher: Arc<Publisher<F, A, E>>, runner: R, role: RoleConfig) -> Self {
        Self {
            publisher,
            runner,
            role,
        }
    }

    /// Starts the review of the ticket's pull request as `run`, with what is left of the
    /// ticket's budget and the same mirrors as its author.
    ///
    /// # Errors
    ///
    /// The publisher's, when the diff cannot be read, and the runner's.
    pub async fn start(
        &self,
        run: RunId,
        issue: &Issue,
        pull_request: &PullRequest,
        budget: Amount,
        mirrors: &[MirrorSpec],
    ) -> PortResult<()> {
        let changes = self.publisher.changes(&issue.ticket).await?;
        let remote = self.publisher.forge().remote(&issue.ticket.repo).await?;
        info!(ticket = %issue.ticket, %run, pull_request = pull_request.id.number, base = %changes.base, "review started");
        let spec = spec(run, issue, changes, remote, mirrors, budget, &self.role);
        self.runner.start(spec).await
    }
}

/// The reviewer's run: a fresh session, never the author's, in a workspace at the head of the
/// base branch, so that every instruction it loads comes from there and none from the branch
/// under review, which reaches it only as a diff.
#[must_use]
pub fn spec(
    run: RunId,
    issue: &Issue,
    changes: Changes,
    remote: GitRemote,
    mirrors: &[MirrorSpec],
    budget: Amount,
    role: &RoleConfig,
) -> RunSpec {
    RunSpec {
        run,
        ticket: issue.ticket.clone(),
        role: Role::Reviewer,
        milestone: issue.milestone.as_ref().map(|m| m.title.clone()),
        model: role.model.clone(),
        budget,
        resume: None,
        workspace: WorkspaceSpec {
            target: TargetSpec {
                repo: issue.ticket.repo.clone(),
                remote,
                checkout: changes.base.0.clone(),
                base: changes.base,
            },
            mirrors: mirrors.to_vec(),
        },
        input: RunInput::Review {
            ticket: TicketText {
                title: issue.title.clone(),
                body: issue.body.clone(),
            },
            diff: changes.diff,
        },
        // The reviewer loads nothing but its base branch: no message reaches it.
        broker_project: None,
    }
}

/// The verdict of a review run, from its manifest.
#[must_use]
pub fn review(manifest: &Manifest) -> Review {
    match &manifest.end {
        None => Review::Running,
        Some(RunEnd::Finished {
            outcome: Outcome::Reviewer(verdict),
        }) => Review::Verdict(verdict.clone()),
        Some(RunEnd::Finished { .. }) => Review::NoVerdict {
            reason: "the run ended with no reviewer outcome".into(),
        },
        Some(RunEnd::BudgetSpent) => Review::NoVerdict {
            reason: "the budget was spent".into(),
        },
        Some(RunEnd::Cancelled) => Review::NoVerdict {
            reason: "the run was cancelled".into(),
        },
        Some(RunEnd::Crashed { reason }) => Review::NoVerdict {
            reason: reason.clone(),
        },
    }
}

#[cfg(test)]
mod tests;
