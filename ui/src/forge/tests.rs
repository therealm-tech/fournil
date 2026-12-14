use std::future::Future;

use domain::outcome::Verdict;
use domain::ports::PortResult;
use domain::ports::forge::{
    AuthorizationGrant, AuthorizationRequest, CiFailure, ForgeAccount, MergedPullRequest,
    PullRequestDraft, ReleaseDraft, RepositoryInfo,
};
use domain::release::Release;
use domain::run::{CommitId, GitRemote, RunId};
use domain::secret::Secret;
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

    impl Releases for Forge {
        fn commit_ci(&self, repo: &RepoRef, commit: &CommitId) -> impl Future<Output = PortResult<CiStatus>> + Send;
        fn close_milestone(&self, repo: &RepoRef, milestone: u64) -> impl Future<Output = PortResult<()>> + Send;
        fn tag(&self, repo: &RepoRef, name: &str) -> impl Future<Output = PortResult<Option<CommitId>>> + Send;
        fn merged_pull_requests(&self, repo: &RepoRef, since_tag: Option<String>) -> impl Future<Output = PortResult<Vec<MergedPullRequest>>> + Send;
        fn merge_commit(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<Option<CommitId>>> + Send;
        fn published_release(&self, repo: &RepoRef, tag: &str) -> impl Future<Output = PortResult<Option<PublishedRelease>>> + Send;
        fn publish_release(&self, repo: &RepoRef, draft: &ReleaseDraft) -> impl Future<Output = PortResult<String>> + Send;
    }

    impl Repositories for Forge {
        fn repository(&self, repo: &RepoRef) -> impl Future<Output = PortResult<RepositoryInfo>> + Send;
        fn repositories(&self, forge: &ForgeId, namespace: &str) -> impl Future<Output = PortResult<Vec<RepositoryInfo>>> + Send;
    }

    impl Accounts for Forge {
        fn authorization_url(&self, forge: &ForgeId, request: &AuthorizationRequest) -> PortResult<String>;
        fn redeem(&self, forge: &ForgeId, grant: &AuthorizationGrant) -> impl Future<Output = PortResult<Secret>> + Send;
        fn identify(&self, forge: &ForgeId, token: &Secret) -> impl Future<Output = PortResult<ForgeAccount>> + Send;
        fn readable(&self, account: &ForgeAccount, repositories: &[RepoRef]) -> impl Future<Output = PortResult<Vec<RepoRef>>> + Send;
        fn readable_with(&self, forge: &ForgeId, token: &Secret, repositories: &[RepoRef]) -> impl Future<Output = PortResult<Vec<RepoRef>>> + Send;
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

fn shop() -> RepoRef {
    RepoRef::new("github", "acme/shop")
}

fn milestone(id: u64, title: &str, open: bool) -> Milestone {
    Milestone {
        id,
        title: title.into(),
        open,
        open_issues: 0,
        closed_issues: 2,
    }
}

/// A forge whose `acme/shop` has `milestones`, and tracks no issue.
fn forge_with_milestones(milestones: Vec<Milestone>) -> MockForge {
    let mut forge = MockForge::new();
    forge
        .expect_tracked_issues()
        .returning(|_| Box::pin(async { Ok(Vec::new()) }));
    forge.expect_milestones().returning(move |repo| {
        let milestones = if repo.path == "acme/shop" {
            milestones.clone()
        } else {
            Vec::new()
        };
        Box::pin(async move { Ok(milestones) })
    });
    forge
}

fn published(version: &str) -> PublishedRelease {
    PublishedRelease {
        url: format!("https://github.com/acme/shop/releases/tag/v{version}"),
        notes: format!("notes of {version}"),
        published_at: None,
    }
}

#[tokio::test]
async fn reads_the_note_of_a_release_pull_request_waiting_for_a_merge() {
    let mut forge = forge_tracking(Vec::new());
    forge
        .expect_pull_request_body()
        .withf(|id| id.number == 9)
        .returning(|_| {
            Box::pin(async {
                Ok(format!(
                    "Releases 1.2.0.\n\n{}\n- Edited\n{}\n",
                    domain::release::NOTE_START,
                    domain::release::NOTE_END
                ))
            })
        });
    forge
        .expect_published_release()
        .returning(|_, _| Box::pin(async { Ok(None) }));
    let opened = crate::testing::release_pull_request_opened(
        "e1",
        "1.2.0",
        9,
        &json!({"source": "releaser"}),
        "2026-12-13T10:00:00Z",
    );

    let snapshot = poll_with(&forge, vec![opened], ForgeSnapshot::default()).await;

    assert_eq!(snapshot.release_note(&shop(), "1.2.0"), Some("- Edited\n"));
}

#[tokio::test]
async fn looks_for_the_latest_published_release_from_the_highest_closed_milestone_down() {
    let mut forge = forge_with_milestones(vec![
        milestone(1, "1.0.0", false),
        milestone(2, "1.1.0", false),
        milestone(3, "1.2.0", false),
    ]);
    forge
        .expect_published_release()
        .times(2)
        .returning(|_, tag| {
            let found = (tag == "v1.1.0").then(|| published("1.1.0"));
            Box::pin(async move { Ok(found) })
        });

    let snapshot = poll_with(&forge, Vec::new(), ForgeSnapshot::default()).await;

    assert!(snapshot.releases_read(&shop()));
    assert_eq!(
        snapshot.released(&EventIndex::default(), &shop()),
        Some("1.1.0".parse().unwrap())
    );
}

#[tokio::test]
async fn reads_the_ci_of_the_default_branch_while_a_milestone_is_open() {
    let mut forge = forge_with_milestones(vec![milestone(3, "1.2.0", true)]);
    forge.expect_repository().returning(|repo| {
        let info = RepositoryInfo {
            repo: repo.clone(),
            description: None,
            default_branch: "main".into(),
            default_head: CommitId("abc".into()),
            required_check: false,
        };
        Box::pin(async move { Ok(info) })
    });
    forge
        .expect_commit_ci()
        .withf(|_, commit| commit.0 == "abc")
        .returning(|_, _| Box::pin(async { Ok(CiStatus::Green) }));

    let snapshot = poll_with(&forge, Vec::new(), ForgeSnapshot::default()).await;

    assert_eq!(snapshot.default_ci(&shop()), Some(CiStatus::Green));
    assert!(snapshot.complete_since(&shop(), 3).is_some());
}
