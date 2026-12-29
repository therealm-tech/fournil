use std::cmp::Reverse;
use std::future::Future;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::PortResult;
use crate::outcome::{ReviewComment, Verdict};
use crate::repo::RepoRef;
use crate::run::{CommitId, GitRemote, RunId};
use crate::ticket::{
    Account, Comment, DependencyStatus, Issue, TicketDraft, TicketId, TicketState,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PullRequestId {
    pub repo: RepoRef,
    pub number: u64,
}

/// The CI of a commit, all its checks or pipelines folded into one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ci", rename_all = "snake_case")]
pub enum CiStatus {
    /// The repository runs no CI on this commit.
    None,
    Pending {
        since: jiff::Timestamp,
    },
    Green,
    Red,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiFailure {
    pub check: String,
    /// The end of the failing job's log.
    pub log: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    Open,
    Merged,
    Closed,
}

/// A change request a person left on a pull request and has not withdrawn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRequest {
    pub author: Account,
    pub comments: Vec<ReviewComment>,
    pub submitted_at: jiff::Timestamp,
}

/// The pull request of a ticket, on the branch `fournil/<issue>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub id: PullRequestId,
    pub url: String,
    pub head: CommitId,
    pub state: PullRequestState,
    pub ci: CiStatus,
    pub change_requests: Vec<ChangeRequest>,
    pub auto_merge: bool,
}

/// The most text the changes requested on a pull request may hold together.
pub const MAX_REQUESTED_TEXT: usize = 1024 * 1024;

impl PullRequest {
    /// Drops the text of the changes no maintainer requested, which no agent is given, and cuts
    /// the rest to `MAX_REQUESTED_TEXT`, those of the accounts with the least access first. Says
    /// whether it cut anything of a maintainer's.
    pub fn cap_change_requests(&mut self) -> bool {
        let (mut requests, others): (Vec<_>, Vec<_>) = self
            .change_requests
            .iter_mut()
            .partition(|request| request.author.access.is_maintainer());
        for request in others {
            request.comments.clear();
        }
        requests.sort_by_key(|request| Reverse(request.author.access));
        let mut left = MAX_REQUESTED_TEXT;
        let mut cut = false;
        for comment in requests.into_iter().flat_map(|r| &mut r.comments) {
            let end = comment.body.floor_char_boundary(left);
            cut |= end < comment.body.len();
            comment.body.truncate(end);
            left -= end;
        }
        cut
    }

    /// What maintainers requested after `since`, or at any time without one. `None` when none
    /// did: a change request may hold no comment. On a public repository anyone can request
    /// changes, and an author run follows what it is given.
    #[must_use]
    pub fn requested_since(&self, since: Option<jiff::Timestamp>) -> Option<Vec<ReviewComment>> {
        let mut requests = self
            .change_requests
            .iter()
            .filter(|c| c.author.access.is_maintainer())
            .filter(|c| since.is_none_or(|since| c.submitted_at > since))
            .peekable();
        requests.peek()?;
        Some(requests.flat_map(|c| c.comments.clone()).collect())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestDraft {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryInfo {
    pub repo: RepoRef,
    pub description: Option<String>,
    pub default_branch: String,
    pub default_head: CommitId,
    /// Whether the default branch requires a CI check to merge, which auto-merge needs.
    pub required_check: bool,
}

/// The issues: what the puller reads, the scheduler labels and comments.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Tickets: Send + Sync {
    /// The open issues carrying a `fournil::*` label. Conditional requests keep it cheap.
    fn tracked_issues(&self, repo: &RepoRef)
    -> impl Future<Output = PortResult<Vec<Issue>>> + Send;

    fn dependency(
        &self,
        target: &TicketId,
    ) -> impl Future<Output = PortResult<DependencyStatus>> + Send;

    /// Replaces the ticket's `fournil::*` label, so it carries exactly one.
    fn set_state(
        &self,
        ticket: &TicketId,
        state: TicketState,
    ) -> impl Future<Output = PortResult<()>> + Send;

    fn comment(
        &self,
        ticket: &TicketId,
        body: &str,
    ) -> impl Future<Output = PortResult<Comment>> + Send;

    /// The comments posted after `since`, or all of them.
    fn comments(
        &self,
        ticket: &TicketId,
        since: Option<jiff::Timestamp>,
    ) -> impl Future<Output = PortResult<Vec<Comment>>> + Send;

    fn close(&self, ticket: &TicketId) -> impl Future<Output = PortResult<()>> + Send;

    /// Opens the issue with no `fournil::*` label: setting `ready` is a maintainer's call.
    fn create(&self, draft: &TicketDraft) -> impl Future<Output = PortResult<TicketId>> + Send;
}

/// The pull requests, all written by the publisher.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait ChangeRequests: Send + Sync {
    /// How the publisher's own clone fetches and pushes.
    fn remote(&self, repo: &RepoRef) -> impl Future<Output = PortResult<GitRemote>> + Send;

    /// The pull request whose head is the ticket's branch, whatever its state.
    fn pull_request(
        &self,
        ticket: &TicketId,
    ) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;

    /// Opens the pull request of the ticket's pushed branch, or updates the open one.
    fn open_pull_request(
        &self,
        ticket: &TicketId,
        draft: &PullRequestDraft,
    ) -> impl Future<Output = PortResult<PullRequest>> + Send;

    fn ci_failures(
        &self,
        pull_request: &PullRequestId,
    ) -> impl Future<Output = PortResult<Vec<CiFailure>>> + Send;

    fn rerun_ci(&self, pull_request: &PullRequestId)
    -> impl Future<Output = PortResult<()>> + Send;

    /// Posts the verdict of the review run `run` as a comment, never as an approval. Posting
    /// the verdict of a run already on the pull request does nothing.
    fn post_verdict(
        &self,
        pull_request: &PullRequestId,
        run: &RunId,
        verdict: &Verdict,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Enables the forge's native auto-merge on the commit `head`, and fails when the pull
    /// request is at another one.
    fn enable_auto_merge(
        &self,
        pull_request: &PullRequestId,
        head: &CommitId,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Turns the forge's native auto-merge off, whoever enabled it, and says whether it was
    /// on. A pull request no longer open is left as it is.
    fn disable_auto_merge(
        &self,
        pull_request: &PullRequestId,
    ) -> impl Future<Output = PortResult<bool>> + Send;
}

/// The repositories themselves: the managed ones and those the agents read as context.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Repositories: Send + Sync {
    fn repository(&self, repo: &RepoRef)
    -> impl Future<Output = PortResult<RepositoryInfo>> + Send;
}

/// Which workspace a repository's credential comes from.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Holders: Send + Sync {
    /// The workspace that manages `repo`, whose forge connection every call about it goes
    /// through.
    ///
    /// # Errors
    ///
    /// No workspace manages it.
    fn holder(&self, repo: &RepoRef) -> PortResult<Uuid>;
}

/// A forge behind the verbs fournil needs. Every argument names its forge in a [`RepoRef`]:
/// one adapter serves one connection of a workspace, and the binary routes each call to the
/// adapter of the connection its repository was attached through.
pub trait Forge: Tickets + ChangeRequests + Repositories {}

impl<T: Tickets + ChangeRequests + Repositories> Forge for T {}
