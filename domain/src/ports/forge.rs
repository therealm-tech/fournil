use std::future::Future;

use serde::{Deserialize, Serialize};

use super::PortResult;
use crate::outcome::{ReviewComment, Verdict};
use crate::release::Release;
use crate::repo::{ForgeId, RepoRef};
use crate::run::{CommitId, GitRemote, RunId};
use crate::secret::Secret;
use crate::ticket::{
    Account, Comment, DependencyStatus, Issue, Milestone, TicketDraft, TicketId, TicketState,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedPullRequest {
    pub number: u64,
    pub title: String,
    pub labels: Vec<String>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseDraft {
    /// `v` and the milestone's title, as [`Release::tag`] writes it.
    pub tag: String,
    pub target: CommitId,
    pub notes: String,
}

/// A release the forge published, as it stands now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedRelease {
    pub url: String,
    /// Its notes, as a person may have edited them since.
    pub notes: String,
    pub published_at: Option<jiff::Timestamp>,
}

/// The issues: what the puller reads, the scheduler labels and comments, `fournil mcp` creates.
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

    fn milestones(&self, repo: &RepoRef)
    -> impl Future<Output = PortResult<Vec<Milestone>>> + Send;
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

    /// The pull request of the release branch [`Release::branch`], whatever its state.
    fn release_pull_request(
        &self,
        release: &Release,
    ) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;

    /// Opens the pull request of the pushed release branch, or updates the open one. fournil
    /// never enables auto-merge on it: a person merges a release.
    fn open_release_pull_request(
        &self,
        release: &Release,
        draft: &PullRequestDraft,
    ) -> impl Future<Output = PortResult<PullRequest>> + Send;

    /// The description of a pull request, as a person may have edited it.
    fn pull_request_body(
        &self,
        pull_request: &PullRequestId,
    ) -> impl Future<Output = PortResult<String>> + Send;

    /// Posts the verdict of the review run `run` as a comment, never as an approval. Posting
    /// the verdict of a run already on the pull request does nothing.
    fn post_verdict(
        &self,
        pull_request: &PullRequestId,
        run: &RunId,
        verdict: &Verdict,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Enables the forge's native auto-merge.
    fn enable_auto_merge(
        &self,
        pull_request: &PullRequestId,
    ) -> impl Future<Output = PortResult<()>> + Send;
}

/// The repositories themselves: the managed ones and those the agents read as context.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Repositories: Send + Sync {
    fn repository(&self, repo: &RepoRef)
    -> impl Future<Output = PortResult<RepositoryInfo>> + Send;

    /// The repositories of `forge` the operator's credential sees under `namespace`, at any
    /// depth: an owner on GitHub, a group on GitLab.
    fn repositories(
        &self,
        forge: &ForgeId,
        namespace: &str,
    ) -> impl Future<Output = PortResult<Vec<RepositoryInfo>>> + Send;
}

/// Milestones closing into releases.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Releases: Send + Sync {
    fn commit_ci(
        &self,
        repo: &RepoRef,
        commit: &CommitId,
    ) -> impl Future<Output = PortResult<CiStatus>> + Send;

    fn close_milestone(
        &self,
        repo: &RepoRef,
        milestone: u64,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// The commit a tag points to, or `None` when there is no such tag.
    fn tag(
        &self,
        repo: &RepoRef,
        name: &str,
    ) -> impl Future<Output = PortResult<Option<CommitId>>> + Send;

    /// The pull requests merged on the default branch after `since_tag`, or ever.
    fn merged_pull_requests(
        &self,
        repo: &RepoRef,
        since_tag: Option<String>,
    ) -> impl Future<Output = PortResult<Vec<MergedPullRequest>>> + Send;

    /// The commit a merged pull request landed as on its base branch, `None` while it is not
    /// merged: the merge commit, or the squashed or rebased commit.
    fn merge_commit(
        &self,
        pull_request: &PullRequestId,
    ) -> impl Future<Output = PortResult<Option<CommitId>>> + Send;

    /// The forge's release of the tag `tag`, `None` when there is none.
    fn published_release(
        &self,
        repo: &RepoRef,
        tag: &str,
    ) -> impl Future<Output = PortResult<Option<PublishedRelease>>> + Send;

    /// Creates the tag on the target and publishes the release in one forge call, so the tag
    /// never exists without its release; an existing release is left as it is.
    fn publish_release(
        &self,
        repo: &RepoRef,
        draft: &ReleaseDraft,
    ) -> impl Future<Output = PortResult<String>> + Send;
}

/// A person's account on a forge, as a token of their own proves it. `id` never changes; the
/// login can.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ForgeAccount {
    pub forge: ForgeId,
    pub id: u64,
    pub login: String,
}

/// Where a browser is sent to let fournil read who the person is: an OAuth authorization
/// request with PKCE (RFC 6749 §4.1.1, RFC 7636 §4.3), its challenge `S256`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizationRequest {
    pub client_id: String,
    pub redirect_uri: String,
    pub state: String,
    pub code_challenge: String,
}

/// What the code the forge sent back is traded with for a token of the person's (RFC 6749
/// §4.1.3, RFC 7636 §4.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizationGrant {
    pub client_id: String,
    pub client_secret: Secret,
    pub code: Secret,
    pub redirect_uri: String,
    pub code_verifier: Secret,
}

/// The people who read the UI: who a token of theirs belongs to, and which repositories they
/// may read. A person's token only ever asks who they are; what they may read is asked with
/// fournil's own credential.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait Accounts: Send + Sync {
    /// The forge's authorization page for `request`, asking for no more than the identity.
    ///
    /// # Errors
    ///
    /// A forge this adapter does not serve.
    fn authorization_url(
        &self,
        forge: &ForgeId,
        request: &AuthorizationRequest,
    ) -> PortResult<String>;

    /// Trades an authorization code for the person's token.
    fn redeem(
        &self,
        forge: &ForgeId,
        grant: &AuthorizationGrant,
    ) -> impl Future<Output = PortResult<Secret>> + Send;

    /// The account `token` belongs to; [`super::PortError::Denied`] for a token the forge
    /// refuses.
    fn identify(
        &self,
        forge: &ForgeId,
        token: &Secret,
    ) -> impl Future<Output = PortResult<ForgeAccount>> + Send;

    /// Which of `repositories`, all on the account's forge, the account may read: everything
    /// shown about a repository, its code included. A repository the forge hides from
    /// fournil's credential counts as unreadable.
    fn readable(
        &self,
        account: &ForgeAccount,
        repositories: &[RepoRef],
    ) -> impl Future<Output = PortResult<Vec<RepoRef>>> + Send;

    /// Which of `repositories`, all on `forge`, `token` itself may read, asked with that
    /// token: a token issued to another application for the same account reads only what it
    /// was granted. A repository the forge hides from the token counts as unreadable.
    fn readable_with(
        &self,
        forge: &ForgeId,
        token: &Secret,
        repositories: &[RepoRef],
    ) -> impl Future<Output = PortResult<Vec<RepoRef>>> + Send;
}

/// A forge behind the verbs fournil needs. Every argument names its forge in a [`RepoRef`]:
/// one adapter serves one forge, and the binary routes each call to the adapter of its forge.
pub trait Forge: Tickets + ChangeRequests + Repositories + Releases {}

impl<T: Tickets + ChangeRequests + Repositories + Releases> Forge for T {}
