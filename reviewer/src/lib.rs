//! The run of the reviewer role on a pull request, in a fresh session on the base branch with the
//! diff as input, and the verdict it ends with.

use domain::command::UnderReview;
use domain::outcome::{Outcome, Role, Verdict};
use domain::run::{
    Allotment, Charge, Manifest, MirrorSpec, RunEnd, RunId, RunInput, RunSpec, TargetSpec,
    TicketText, WorkspaceSpec,
};
use domain::ticket::Issue;
use domain::tools::Tooling;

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

/// The reviewer's run: a fresh session, never the author's, in `target`, at the head of the base
/// branch, so that every instruction it loads comes from there and none from the branch
/// under review, which reaches it only as a diff.
#[must_use]
pub fn spec(
    run: RunId,
    issue: &Issue,
    under_review: UnderReview,
    target: TargetSpec,
    mirrors: &[MirrorSpec],
    allotment: Allotment,
    charge: Charge,
) -> RunSpec {
    RunSpec {
        run,
        ticket: issue.ticket.clone(),
        role: Role::Reviewer,
        model: allotment.model,
        budget: allotment.budget,
        charge,
        resume: None,
        workspace: WorkspaceSpec {
            target,
            mirrors: mirrors.to_vec(),
        },
        input: RunInput::Review {
            ticket: TicketText {
                title: issue.title.clone(),
                body: issue.body.clone(),
            },
            head: under_review.head,
            diff: under_review.diff,
        },
        // The reviewer loads nothing but its base branch: no message reaches it.
        broker_projects: vec![],
        broker: None,
        tooling: Tooling::Default,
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
        Some(RunEnd::ConnectionUnusable) => Review::NoVerdict {
            reason: "the workspace no longer reached the repository".into(),
        },
        Some(RunEnd::TimedOut) => Review::NoVerdict {
            reason: "the run went past the longest a run may last".into(),
        },
        Some(RunEnd::Crashed { reason } | RunEnd::ToolsUnavailable { reason }) => {
            Review::NoVerdict {
                reason: reason.clone(),
            }
        }
    }
}

#[cfg(test)]
mod tests;
