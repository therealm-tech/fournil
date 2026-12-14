//! Routes every forge call to the adapter of the forge its repository names.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use domain::config::{ForgeConfig, OperatorConfig};
use domain::outcome::Verdict;
use domain::ports::forge::{
    Accounts, AuthorizationGrant, AuthorizationRequest, ChangeRequests, CiFailure, CiStatus,
    ForgeAccount, MergedPullRequest, PublishedRelease, PullRequest, PullRequestDraft,
    PullRequestId, ReleaseDraft, Releases, Repositories, RepositoryInfo, Tickets,
};
use domain::ports::{PortError, PortResult};
use domain::release::Release;
use domain::repo::{ForgeId, RepoRef};
use domain::run::{CommitId, GitRemote, RunId};
use domain::secret::Secret;
use domain::ticket::{
    Comment, DependencyStatus, Issue, Milestone, TicketDraft, TicketId, TicketState,
};
use forge_github::{GithubError, GithubForge};
use forge_gitlab::GitlabForge;
use forge_gitlab::transport::TransportError;

#[derive(Debug, thiserror::Error)]
pub enum ForgesError {
    #[error("the forge `{0}`: {1}")]
    Github(ForgeId, #[source] GithubError),
    #[error("cannot read the token file of the forge `{forge}`: {path}")]
    GitlabToken {
        forge: ForgeId,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the forge `{0}`: {1}")]
    Gitlab(ForgeId, #[source] TransportError),
}

#[derive(Debug, thiserror::Error)]
#[error("no forge `{0}` is configured")]
struct UnknownForge(ForgeId);

enum Adapter {
    Github(Box<GithubForge>),
    Gitlab(GitlabForge),
}

/// Every configured forge behind the forge ports, shared by the components that talk to them.
#[derive(Clone)]
pub struct Forges {
    adapters: Arc<BTreeMap<ForgeId, Adapter>>,
}

impl Forges {
    /// One adapter per forge of `config`, each reading its credential from the file the
    /// configuration names.
    ///
    /// # Errors
    ///
    /// A credential file that cannot be read, or an adapter that refuses its settings.
    pub fn from_config(config: &OperatorConfig) -> Result<Self, ForgesError> {
        let directory = config.forge_directory();
        let mut adapters = BTreeMap::new();
        for (id, forge) in &config.forges {
            let adapter = match forge {
                ForgeConfig::Github { .. } => Adapter::Github(Box::new(
                    GithubForge::from_config(id, forge, directory.clone())
                        .map_err(|e| ForgesError::Github(id.clone(), e))?,
                )),
                ForgeConfig::Gitlab { url, token_file } => {
                    let token = forge_gitlab::read_token(token_file).map_err(|source| {
                        ForgesError::GitlabToken {
                            forge: id.clone(),
                            path: token_file.clone(),
                            source,
                        }
                    })?;
                    Adapter::Gitlab(
                        GitlabForge::new(id.clone(), url, token, directory.clone())
                            .map_err(|e| ForgesError::Gitlab(id.clone(), e))?,
                    )
                }
            };
            tracing::debug!(forge = %id, kind = ?forge.kind(), url = forge.web_url(), "forge adapter ready");
            adapters.insert(id.clone(), adapter);
        }
        Ok(Self {
            adapters: Arc::new(adapters),
        })
    }

    fn adapter(&self, forge: &ForgeId) -> PortResult<&Adapter> {
        self.adapters
            .get(forge)
            .ok_or_else(|| PortError::Other(Box::new(UnknownForge(forge.clone()))))
    }
}

/// Calls `$call` on the adapter of `$forge`, whichever kind it is.
macro_rules! route {
    ($self:ident, $forge:expr, |$adapter:ident| $call:expr) => {
        match $self.adapter($forge)? {
            Adapter::Github($adapter) => $call.await,
            Adapter::Gitlab($adapter) => $call.await,
        }
    };
}

impl Tickets for Forges {
    async fn tracked_issues(&self, repo: &RepoRef) -> PortResult<Vec<Issue>> {
        route!(self, &repo.forge, |f| f.tracked_issues(repo))
    }

    async fn dependency(&self, target: &TicketId) -> PortResult<DependencyStatus> {
        route!(self, &target.repo.forge, |f| f.dependency(target))
    }

    async fn set_state(&self, ticket: &TicketId, state: TicketState) -> PortResult<()> {
        route!(self, &ticket.repo.forge, |f| f.set_state(ticket, state))
    }

    async fn comment(&self, ticket: &TicketId, body: &str) -> PortResult<Comment> {
        route!(self, &ticket.repo.forge, |f| f.comment(ticket, body))
    }

    async fn comments(
        &self,
        ticket: &TicketId,
        since: Option<jiff::Timestamp>,
    ) -> PortResult<Vec<Comment>> {
        route!(self, &ticket.repo.forge, |f| f.comments(ticket, since))
    }

    async fn close(&self, ticket: &TicketId) -> PortResult<()> {
        route!(self, &ticket.repo.forge, |f| f.close(ticket))
    }

    async fn create(&self, draft: &TicketDraft) -> PortResult<TicketId> {
        route!(self, &draft.repo.forge, |f| f.create(draft))
    }

    async fn milestones(&self, repo: &RepoRef) -> PortResult<Vec<Milestone>> {
        route!(self, &repo.forge, |f| f.milestones(repo))
    }
}

impl ChangeRequests for Forges {
    async fn remote(&self, repo: &RepoRef) -> PortResult<GitRemote> {
        route!(self, &repo.forge, |f| f.remote(repo))
    }

    async fn pull_request(&self, ticket: &TicketId) -> PortResult<Option<PullRequest>> {
        route!(self, &ticket.repo.forge, |f| f.pull_request(ticket))
    }

    async fn open_pull_request(
        &self,
        ticket: &TicketId,
        draft: &PullRequestDraft,
    ) -> PortResult<PullRequest> {
        route!(self, &ticket.repo.forge, |f| f
            .open_pull_request(ticket, draft))
    }

    async fn ci_failures(&self, pull_request: &PullRequestId) -> PortResult<Vec<CiFailure>> {
        route!(self, &pull_request.repo.forge, |f| f
            .ci_failures(pull_request))
    }

    async fn rerun_ci(&self, pull_request: &PullRequestId) -> PortResult<()> {
        route!(self, &pull_request.repo.forge, |f| f.rerun_ci(pull_request))
    }

    async fn release_pull_request(&self, release: &Release) -> PortResult<Option<PullRequest>> {
        route!(self, &release.repo.forge, |f| f
            .release_pull_request(release))
    }

    async fn open_release_pull_request(
        &self,
        release: &Release,
        draft: &PullRequestDraft,
    ) -> PortResult<PullRequest> {
        route!(self, &release.repo.forge, |f| f
            .open_release_pull_request(release, draft))
    }

    async fn post_verdict(
        &self,
        pull_request: &PullRequestId,
        review: &RunId,
        verdict: &Verdict,
    ) -> PortResult<()> {
        route!(self, &pull_request.repo.forge, |f| f.post_verdict(
            pull_request,
            review,
            verdict
        ))
    }

    async fn pull_request_body(&self, pull_request: &PullRequestId) -> PortResult<String> {
        route!(self, &pull_request.repo.forge, |f| f
            .pull_request_body(pull_request))
    }

    async fn enable_auto_merge(&self, pull_request: &PullRequestId) -> PortResult<()> {
        route!(self, &pull_request.repo.forge, |f| f
            .enable_auto_merge(pull_request))
    }
}

impl Repositories for Forges {
    async fn repository(&self, repo: &RepoRef) -> PortResult<RepositoryInfo> {
        route!(self, &repo.forge, |f| f.repository(repo))
    }

    async fn repositories(
        &self,
        forge: &ForgeId,
        namespace: &str,
    ) -> PortResult<Vec<RepositoryInfo>> {
        route!(self, forge, |f| f.repositories(forge, namespace))
    }
}

impl Accounts for Forges {
    fn authorization_url(
        &self,
        forge: &ForgeId,
        request: &AuthorizationRequest,
    ) -> PortResult<String> {
        match self.adapter(forge)? {
            Adapter::Github(f) => f.authorization_url(forge, request),
            Adapter::Gitlab(f) => f.authorization_url(forge, request),
        }
    }

    async fn redeem(&self, forge: &ForgeId, grant: &AuthorizationGrant) -> PortResult<Secret> {
        route!(self, forge, |f| f.redeem(forge, grant))
    }

    async fn identify(&self, forge: &ForgeId, token: &Secret) -> PortResult<ForgeAccount> {
        route!(self, forge, |f| f.identify(forge, token))
    }

    async fn readable(
        &self,
        account: &ForgeAccount,
        repositories: &[RepoRef],
    ) -> PortResult<Vec<RepoRef>> {
        route!(self, &account.forge, |f| f.readable(account, repositories))
    }

    async fn readable_with(
        &self,
        forge: &ForgeId,
        token: &Secret,
        repositories: &[RepoRef],
    ) -> PortResult<Vec<RepoRef>> {
        route!(self, forge, |f| f.readable_with(forge, token, repositories))
    }
}

impl Releases for Forges {
    async fn commit_ci(&self, repo: &RepoRef, commit: &CommitId) -> PortResult<CiStatus> {
        route!(self, &repo.forge, |f| f.commit_ci(repo, commit))
    }

    async fn close_milestone(&self, repo: &RepoRef, milestone: u64) -> PortResult<()> {
        route!(self, &repo.forge, |f| f.close_milestone(repo, milestone))
    }

    async fn tag(&self, repo: &RepoRef, name: &str) -> PortResult<Option<CommitId>> {
        route!(self, &repo.forge, |f| f.tag(repo, name))
    }

    async fn merged_pull_requests(
        &self,
        repo: &RepoRef,
        since_tag: Option<String>,
    ) -> PortResult<Vec<MergedPullRequest>> {
        route!(self, &repo.forge, |f| f
            .merged_pull_requests(repo, since_tag))
    }

    async fn merge_commit(&self, pull_request: &PullRequestId) -> PortResult<Option<CommitId>> {
        route!(self, &pull_request.repo.forge, |f| f
            .merge_commit(pull_request))
    }

    async fn published_release(
        &self,
        repo: &RepoRef,
        tag: &str,
    ) -> PortResult<Option<PublishedRelease>> {
        route!(self, &repo.forge, |f| f.published_release(repo, tag))
    }

    async fn publish_release(&self, repo: &RepoRef, draft: &ReleaseDraft) -> PortResult<String> {
        route!(self, &repo.forge, |f| f.publish_release(repo, draft))
    }
}
