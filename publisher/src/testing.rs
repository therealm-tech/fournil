//! Test doubles shared by the publisher's tests: a forge mock spanning the ports the publisher
//! uses, and a bare repository standing in for the forge's git remote.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use domain::event::{Cause, EventId, EventKind, NewEvent, Source};
use domain::outcome::Verdict;
use domain::ports::PortResult;
use domain::ports::artifacts::MockArtifactStore;
use domain::ports::event_log::MockEventLog;
use domain::ports::forge::{
    ChangeRequests, CiFailure, CiStatus, MergedPullRequest, PublishedRelease, PullRequest,
    PullRequestDraft, PullRequestId, PullRequestState, ReleaseDraft, Releases, Repositories,
    RepositoryInfo,
};
use domain::release::Release;
use domain::repo::{ForgeId, RepoRef};
use domain::run::{Bundle, CommitId, GitRemote, RunId};
use domain::secret::Secret;
use domain::ticket::TicketId;
use tempfile::TempDir;

mockall::mock! {
    pub Forge {}

    impl ChangeRequests for Forge {
        fn remote(&self, repo: &RepoRef) -> impl Future<Output = PortResult<GitRemote>> + Send;
        fn pull_request(
            &self,
            ticket: &TicketId,
        ) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
        fn open_pull_request(
            &self,
            ticket: &TicketId,
            draft: &PullRequestDraft,
        ) -> impl Future<Output = PortResult<PullRequest>> + Send;
        fn release_pull_request(
            &self,
            release: &Release,
        ) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
        fn open_release_pull_request(
            &self,
            release: &Release,
            draft: &PullRequestDraft,
        ) -> impl Future<Output = PortResult<PullRequest>> + Send;
        fn pull_request_body(
            &self,
            pull_request: &PullRequestId,
        ) -> impl Future<Output = PortResult<String>> + Send;
        fn ci_failures(
            &self,
            pull_request: &PullRequestId,
        ) -> impl Future<Output = PortResult<Vec<CiFailure>>> + Send;
        fn rerun_ci(
            &self,
            pull_request: &PullRequestId,
        ) -> impl Future<Output = PortResult<()>> + Send;
        fn post_verdict(
            &self,
            pull_request: &PullRequestId,
            run: &RunId,
            verdict: &Verdict,
        ) -> impl Future<Output = PortResult<()>> + Send;
        fn enable_auto_merge(
            &self,
            pull_request: &PullRequestId,
        ) -> impl Future<Output = PortResult<()>> + Send;
    }

    impl Repositories for Forge {
        fn repository(
            &self,
            repo: &RepoRef,
        ) -> impl Future<Output = PortResult<RepositoryInfo>> + Send;
        fn repositories(
            &self,
            forge: &ForgeId,
            namespace: &str,
        ) -> impl Future<Output = PortResult<Vec<RepositoryInfo>>> + Send;
    }

    impl Releases for Forge {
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
        fn tag(
            &self,
            repo: &RepoRef,
            name: &str,
        ) -> impl Future<Output = PortResult<Option<CommitId>>> + Send;
        fn merged_pull_requests(
            &self,
            repo: &RepoRef,
            since_tag: Option<String>,
        ) -> impl Future<Output = PortResult<Vec<MergedPullRequest>>> + Send;
        fn merge_commit(
            &self,
            pull_request: &PullRequestId,
        ) -> impl Future<Output = PortResult<Option<CommitId>>> + Send;
        fn published_release(
            &self,
            repo: &RepoRef,
            tag: &str,
        ) -> impl Future<Output = PortResult<Option<PublishedRelease>>> + Send;
        fn publish_release(
            &self,
            repo: &RepoRef,
            draft: &ReleaseDraft,
        ) -> impl Future<Output = PortResult<String>> + Send;
    }
}

pub fn shop() -> RepoRef {
    RepoRef::new("github", "acme/shop")
}

pub fn pull_request(number: u64, state: PullRequestState) -> PullRequest {
    PullRequest {
        id: PullRequestId {
            repo: shop(),
            number,
        },
        url: format!("https://github.com/acme/shop/pull/{number}"),
        head: CommitId("0".repeat(40)),
        state,
        ci: CiStatus::None,
        change_requests: Vec::new(),
        auto_merge: false,
    }
}

/// Runs git with none of the machine's configuration, as the publisher does.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "agent")
        .env("GIT_AUTHOR_EMAIL", "agent@example.com")
        .env("GIT_COMMITTER_NAME", "agent")
        .env("GIT_COMMITTER_EMAIL", "agent@example.com")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A bare repository on `main` standing in for the forge, a working clone to change it, and
/// room for the publisher's state.
pub struct Origin {
    root: TempDir,
}

impl Origin {
    pub fn new() -> Self {
        let root = TempDir::new().unwrap();
        let origin = Self { root };
        git(
            origin.root.path(),
            &[
                "init",
                "--quiet",
                "--bare",
                "--initial-branch=main",
                "origin.git",
            ],
        );
        git(
            origin.root.path(),
            &["clone", "--quiet", "origin.git", "work"],
        );
        origin.commit("main", "README.md", "# shop\n");
        origin
    }

    pub fn state_dir(&self) -> PathBuf {
        self.root.path().join("state")
    }

    fn work(&self) -> PathBuf {
        self.root.path().join("work")
    }

    fn bare(&self) -> PathBuf {
        self.root.path().join("origin.git")
    }

    pub fn remote(&self) -> GitRemote {
        GitRemote {
            url: self.bare().display().to_string(),
            username: "fournil".into(),
            token: Secret::new("unused"),
        }
    }

    /// Commits `content` to `file` on top of `branch` and pushes it.
    pub fn commit(&self, branch: &str, file: &str, content: &str) -> CommitId {
        let work = self.work();
        git(&work, &["checkout", "--quiet", "-B", branch]);
        if self.head(branch).is_some() {
            git(
                &work,
                &["reset", "--quiet", "--hard", &format!("origin/{branch}")],
            );
        }
        std::fs::write(work.join(file), content).unwrap();
        git(&work, &["add", file]);
        git(
            &work,
            &["commit", "--quiet", "-m", &format!("change {file}")],
        );
        git(&work, &["push", "--quiet", "origin", branch]);
        git(&work, &["fetch", "--quiet", "origin"]);
        CommitId(git(&work, &["rev-parse", "HEAD"]))
    }

    pub fn head(&self, branch: &str) -> Option<CommitId> {
        let output = Command::new("git")
            .current_dir(self.bare())
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .output()
            .unwrap();
        output
            .status
            .success()
            .then(|| CommitId(String::from_utf8_lossy(&output.stdout).trim().to_owned()))
    }

    /// A commit of `branch`, at `depth` commits below its head.
    pub fn parent(&self, branch: &str, depth: u32) -> CommitId {
        CommitId(git(
            &self.bare(),
            &["rev-parse", &format!("refs/heads/{branch}~{depth}")],
        ))
    }

    pub fn file(&self, branch: &str, file: &str) -> String {
        git(
            &self.bare(),
            &["show", &format!("refs/heads/{branch}:{file}")],
        )
    }

    /// What a runner hands over: the bundle of one commit writing `content` to `file` on top
    /// of `base`, its only ref `refs/heads/<branch>`.
    pub fn bundle(
        &self,
        base: &CommitId,
        branch: &str,
        file: &str,
        content: &str,
    ) -> (PathBuf, Bundle) {
        let sandbox = self.root.path().join(format!("sandbox-{}", base.0));
        if !sandbox.exists() {
            git(
                self.root.path(),
                &["clone", "--quiet", "origin.git", sandbox.to_str().unwrap()],
            );
        }
        git(&sandbox, &["fetch", "--quiet", "origin"]);
        git(&sandbox, &["checkout", "--quiet", "-B", branch, &base.0]);
        std::fs::write(sandbox.join(file), content).unwrap();
        git(&sandbox, &["add", file]);
        git(
            &sandbox,
            &["commit", "--quiet", "-m", &format!("write {file}")],
        );
        let tip = CommitId(git(&sandbox, &["rev-parse", "HEAD"]));
        let path = self.root.path().join(format!("{}.bundle", tip.0));
        git(
            &sandbox,
            &[
                "bundle",
                "create",
                "--quiet",
                path.to_str().unwrap(),
                &format!("refs/heads/{branch}"),
                &format!("^{}", base.0),
            ],
        );
        (
            path,
            Bundle {
                base: base.clone(),
                tip,
            },
        )
    }

    /// A forge whose repository and remote are this origin.
    pub fn forge(&self) -> MockForge {
        let mut forge = MockForge::new();
        let remote = self.remote();
        forge
            .expect_remote()
            .returning(move |_| Box::pin(std::future::ready(Ok(remote.clone()))));
        let bare = self.bare();
        forge.expect_repository().returning(move |_| {
            let head = git(&bare, &["rev-parse", "refs/heads/main"]);
            Box::pin(std::future::ready(Ok(RepositoryInfo {
                repo: shop(),
                description: None,
                default_branch: "main".into(),
                default_head: CommitId(head),
                required_check: true,
            })))
        });
        forge
    }
}

/// An artifact store holding the bundle at `path` for `run`.
pub fn artifacts_with(run: &RunId, path: &Path) -> MockArtifactStore {
    let mut artifacts = MockArtifactStore::new();
    let run = run.clone();
    let path = path.to_owned();
    artifacts
        .expect_fetch_bundle()
        .withf(move |r, _| *r == run)
        .returning(move |_, into| {
            std::fs::copy(&path, into).unwrap();
            Box::pin(std::future::ready(Ok(())))
        });
    artifacts
}

/// What a double was given, for the test to look at.
pub type Kept<T> = Arc<Mutex<Vec<T>>>;

/// The chain the tests hand the publisher.
pub fn cause() -> Cause {
    Cause {
        correlation_id: "0193c1ef-f2d0-7a44-8c11-5b9e0d3a2e18".into(),
        causation_id: "0193c1ef-f2d0-7a44-8c11-5b9e0d3a2e18".into(),
        traceparent: None,
    }
}

/// An event log that keeps what it is given, and accepts only the publisher's events in the
/// chain of [`cause`].
pub fn recorded_events() -> (MockEventLog, Kept<EventKind>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut log = MockEventLog::new();
    let kept = Arc::clone(&events);
    log.expect_append()
        .withf(|event: &NewEvent| event.source == Source::Publisher && event.cause == cause())
        .returning(move |event: &NewEvent| {
            kept.lock().unwrap().push(event.kind.clone());
            Box::pin(std::future::ready(Ok(EventId::generate())))
        });
    (log, events)
}
