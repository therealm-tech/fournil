//! What the scheduler asks of the publisher, and what the publisher answers.

use serde::{Deserialize, Serialize};

use crate::outcome::Verdict;
use crate::ports::forge::{PullRequest, PullRequestId};
use crate::run::{CommitId, RunId};

/// One thing to do on the forge for a ticket. Doing it twice changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Command {
    /// Pushes the bundle of the author run `run` to the ticket's branch, and opens or updates
    /// its pull request, whose auto-merge it turns off before the push.
    Publish { run: RunId, title: String },
    /// Rebases the pull request, seen at `head`, on its base branch when the branch lacks its
    /// head, turning auto-merge off before the push.
    Update {
        pull_request: PullRequestId,
        head: CommitId,
    },
    /// Measures what the pull request, seen at `head`, changes.
    Changes { head: CommitId },
    /// Reads what the pull request, seen at `head`, changes, for the reviewer.
    Review { head: CommitId },
    /// Posts the verdict of the review run `run` as a comment, never as an approval, and only
    /// once however often it is asked to.
    PostVerdict {
        pull_request: PullRequestId,
        run: RunId,
        verdict: Verdict,
    },
    /// Enables the forge's auto-merge on the commit `head` alone, failing on another one.
    EnableAutoMerge {
        pull_request: PullRequestId,
        head: CommitId,
    },
    /// Turns the forge's auto-merge off, if it is on.
    DisableAutoMerge { pull_request: PullRequestId },
    /// Runs the CI again as it is, after the author run `run` found the failure was not the
    /// change's.
    RerunCi {
        pull_request: PullRequestId,
        run: RunId,
    },
}

impl Command {
    /// Which of a ticket's commands this one is: asked again, it is the same one. It names the
    /// head it was asked for, so that an answer about another is never taken for its own.
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Publish { run, .. } => format!("publish:{run}"),
            Self::Update { head, .. } => format!("update:{head}"),
            Self::Changes { head } => format!("changes:{head}"),
            Self::Review { head } => format!("review:{head}"),
            Self::PostVerdict { run, .. } => format!("post_verdict:{run}"),
            Self::EnableAutoMerge { head, .. } => format!("enable_auto_merge:{head}"),
            Self::DisableAutoMerge { pull_request } => {
                format!("disable_auto_merge:{}", pull_request.number)
            }
            Self::RerunCi { run, .. } => format!("rerun_ci:{run}"),
        }
    }
}

/// What a command did, once done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "did", content = "with", rename_all = "snake_case")]
pub enum Report {
    Published(Publication),
    Updated(Update),
    Measured(Changes),
    Read(UnderReview),
    /// Nothing to say beyond that it is done.
    Done,
}

/// What publishing an author run gave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Publication {
    Opened(PullRequest),
    /// The commits do not apply on the default branch: back to the author.
    Conflict {
        files: Vec<String>,
    },
}

/// What bringing a pull request up to date with its default branch gave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Update {
    /// The branch, at `head`, holds the default branch's head.
    UpToDate {
        head: CommitId,
    },
    /// Rebased cleanly and pushed: the CI runs again.
    Rebased,
    Conflict {
        files: Vec<String>,
    },
}

/// What a pull request changes, from where its branch leaves the default branch: what the
/// auto-merge gates check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    /// The head of the ticket's branch they were measured at.
    pub head: CommitId,
    pub files: Vec<String>,
    pub lines: u32,
}

/// What the reviewer reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnderReview {
    /// The head of the default branch, which the reviewer reads the repository at.
    pub base: CommitId,
    /// The head of the ticket's branch, where `diff` ends.
    pub head: CommitId,
    pub diff: String,
}

/// Where a command the scheduler asked for stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Waiting,
    Done(Report),
}
