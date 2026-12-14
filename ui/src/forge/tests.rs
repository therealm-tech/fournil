use std::future::Future;

use domain::outcome::Verdict;
use domain::ports::PortResult;
use domain::ports::forge::{
    CiFailure, CiStatus, PullRequestDraft, PullRequestId, PullRequestState,
};
use domain::release::Release;
use domain::run::{CommitId, GitRemote, RunId};
use domain::ticket::{Access, Account, Comment, IssueNumber, TicketDraft, TicketState};
use serde_json::json;

use super::*;
use crate::testing::{about, config, event};

mockall::mock! {
    pub Forge {}

    impl Tickets for Forge {
        fn tracked_issues(&self, repo: &RepoRef) -> impl Future<Output = PortResult<Vec<Issue>>> + Send;
        fn dependency(&self, target: &TicketId) -> impl Future<Output = PortResult<DependencyStatus>> + Send;
        fn set_state(&self, ticket: &TicketId, state: TicketState) -> impl Future<Output = PortResult<()>> + Send;
        fn comment(&self, ticket: &TicketId, body: &str) -> impl Future<Output = PortResult<Comment>> + Send;
        fn comments(&self, ticket: &TicketId, since: Option<jiff::Timestamp>) -> impl Future<Output = PortResult<Vec<Comment>>> + Send;
        fn close(&self, ticket: &TicketId) -> impl Future<Output = PortResult<()>> + Send;
        fn create(&self, draft: &TicketDraft) -> impl Future<Output = PortResult<TicketId>> + Send;
        fn milestones(&self, repo: &RepoRef) -> impl Future<Output = PortResult<Vec<Milestone>>> + Send;
    }

    impl ChangeRequests for Forge {
        fn remote(&self, repo: &RepoRef) -> impl Future<Output = PortResult<GitRemote>> + Send;
        fn pull_request(&self, ticket: &TicketId) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
        fn open_pull_request(&self, ticket: &TicketId, draft: &PullRequestDraft) -> impl Future<Output = PortResult<PullRequest>> + Send;
        fn ci_failures(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<Vec<CiFailure>>> + Send;
        fn rerun_ci(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<()>> + Send;
        fn release_pull_request(&self, release: &Release) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
        fn open_release_pull_request(&self, release: &Release, draft: &PullRequestDraft) -> impl Future<Output = PortResult<PullRequest>> + Send;
        fn pull_request_body(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<String>> + Send;
        fn post_verdict(&self, pull_request: &PullRequestId, run: &RunId, verdict: &Verdict) -> impl Future<Output = PortResult<()>> + Send;
        fn enable_auto_merge(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<()>> + Send;
    }
}

pub fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github", "acme/shop"),
        issue: IssueNumber(issue),
    }
}

pub fn issue(number: u64, title: &str, state: TicketState) -> Issue {
    let author = Account {
        login: "ada".into(),
        access: Access::Write,
    };
    Issue {
        ticket: ticket(number),
        title: title.into(),
        body: String::new(),
        author: author.clone(),
        state,
        ready_by: Some(author),
        ready_at: None,
        milestone: Some(Milestone {
            id: 3,
            title: "1.2.0".into(),
            open: true,
            open_issues: 1,
            closed_issues: 0,
        }),
        depends_on: Vec::new(),
        unresolved_depends_on: Vec::new(),
    }
}

pub fn pull_request(issue: u64, state: PullRequestState) -> PullRequest {
    PullRequest {
        id: PullRequestId {
            repo: RepoRef::new("github", "acme/shop"),
            number: 70 + issue,
        },
        url: format!("https://github.com/acme/shop/pull/{}", 70 + issue),
        head: CommitId("def456".into()),
        state,
        ci: CiStatus::Green,
        change_requests: Vec::new(),
        auto_merge: false,
    }
}

/// A forge whose `acme/shop` tracks `issues`, and whose other repositories track none.
pub fn forge_tracking(issues: Vec<Issue>) -> MockForge {
    let mut forge = MockForge::new();
    forge.expect_tracked_issues().returning(move |repo| {
        let issues = if repo.path == "acme/shop" {
            issues.clone()
        } else {
            Vec::new()
        };
        Box::pin(async move { Ok(issues) })
    });
    forge
        .expect_milestones()
        .returning(|_| Box::pin(async { Ok(Vec::new()) }));
    forge
}

fn pull_request_opened(issue: u64) -> crate::index::LoggedEvent {
    event(
        "e1",
        "pull_request.opened",
        "2026-12-13T10:00:00Z",
        &about(
            "acme/shop",
            issue,
            &json!({"runId": "r1", "pullRequest": 70 + issue, "url": "u"}),
        ),
    )
}

async fn poll_with(
    forge: &MockForge,
    events: Vec<crate::index::LoggedEvent>,
    snapshot: ForgeSnapshot,
) -> ForgeSnapshot {
    let dir = tempfile::tempdir().unwrap();
    let mut index = EventIndex::default();
    index.extend(events, jiff::Timestamp::now());
    let snapshot = RwLock::new(snapshot);

    poll(forge, &config(dir.path()), &RwLock::new(index), &snapshot).await;

    snapshot.into_inner().unwrap()
}

#[tokio::test]
async fn reads_the_tracked_issues_of_every_managed_repository() {
    let forge = forge_tracking(vec![issue(1, "Add a --json flag", TicketState::Running)]);

    let snapshot = poll_with(&forge, Vec::new(), ForgeSnapshot::default()).await;

    assert_eq!(
        snapshot.issue(&ticket(1)).map(|i| i.state),
        Some(TicketState::Running)
    );
}

#[tokio::test]
async fn keeps_the_title_of_an_issue_no_longer_tracked() {
    let mut snapshot = ForgeSnapshot::default();
    snapshot.set_tracked(
        &RepoRef::new("github", "acme/shop"),
        vec![issue(1, "Add a --json flag", TicketState::Merging)],
    );
    let mut forge = forge_tracking(Vec::new());
    forge
        .expect_dependency()
        .returning(|_| Box::pin(async { Ok(DependencyStatus::Merged) }));

    let snapshot = poll_with(&forge, Vec::new(), snapshot).await;

    assert_eq!(snapshot.title(&ticket(1)), Some("Add a --json flag"));
}

#[tokio::test]
async fn reads_the_pull_request_of_a_tracked_ticket_that_opened_one() {
    let mut forge = forge_tracking(vec![issue(1, "t", TicketState::Ci)]);
    forge
        .expect_pull_request()
        .times(1)
        .returning(|_| Box::pin(async { Ok(Some(pull_request(1, PullRequestState::Open))) }));

    let snapshot = poll_with(
        &forge,
        vec![pull_request_opened(1)],
        ForgeSnapshot::default(),
    )
    .await;

    assert_eq!(
        snapshot.pull_request(&ticket(1)).map(|pr| pr.id.number),
        Some(71)
    );
}

#[tokio::test]
async fn reads_no_pull_request_again_once_an_untracked_ticket_merged_it() {
    let mut snapshot = ForgeSnapshot::default();
    snapshot.set_pull_request(ticket(1), Some(pull_request(1, PullRequestState::Merged)));
    snapshot.set_status(ticket(1), DependencyStatus::Merged);
    let mut forge = forge_tracking(Vec::new());
    forge.expect_pull_request().never();
    forge.expect_dependency().never();

    let snapshot = poll_with(&forge, vec![pull_request_opened(1)], snapshot).await;

    assert_eq!(snapshot.status(&ticket(1)), Some(DependencyStatus::Merged));
}

#[tokio::test]
async fn asks_where_a_ticket_of_the_log_stands_once_the_forge_no_longer_tracks_it() {
    let mut forge = forge_tracking(Vec::new());
    forge
        .expect_dependency()
        .times(1)
        .returning(|_| Box::pin(async { Ok(DependencyStatus::Closed) }));
    forge
        .expect_pull_request()
        .returning(|_| Box::pin(async { Ok(None) }));

    let snapshot = poll_with(
        &forge,
        vec![pull_request_opened(1)],
        ForgeSnapshot::default(),
    )
    .await;

    assert_eq!(snapshot.status(&ticket(1)), Some(DependencyStatus::Closed));
}

#[tokio::test]
async fn stops_asking_a_forge_that_rate_limits_until_the_next_poll() {
    let mut forge = MockForge::new();
    forge
        .expect_tracked_issues()
        .times(1)
        .returning(|_| Box::pin(async { Err(PortError::RateLimited { retry_after: None }) }));
    forge.expect_milestones().never();

    let snapshot = poll_with(&forge, Vec::new(), ForgeSnapshot::default()).await;

    assert!(snapshot.tracked().next().is_none());
}
