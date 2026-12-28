//! Tests against a real GitHub repository, ignored by default: `task test:sandbox:github` runs
//! them, one at a time. Each one removes what it created, failed or not.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use domain::outcome::Verdict;
use domain::ports::forge::{
    ChangeRequests, CiStatus, PullRequest, PullRequestDraft, Repositories, Tickets,
};
use domain::repo::{ForgeId, RepoRef};
use domain::run::{CommitId, RunId};
use domain::secret::Secret;
use domain::ticket::{Access, DependencyStatus, Issue, TicketDraft, TicketId, TicketState};
use jiff::Timestamp;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use crate::model::{Comment, Label};
use crate::testing::directory;
use crate::{GithubForge, GithubSettings, Location};

/// A red CI takes a few minutes on the sandbox's runners.
const CI_DEADLINE: Duration = Duration::from_mins(15);
const CI_POLL: Duration = Duration::from_secs(20);
/// GitHub's issue listing trails a label by a few seconds, while the issue itself already
/// shows it.
const LISTING_DEADLINE: Duration = Duration::from_mins(1);
const LISTING_POLL: Duration = Duration::from_secs(1);

enum Created {
    Issue(u64),
    Branch(String),
    Pull(u64),
}

struct Sandbox {
    forge: GithubForge,
    repo: RepoRef,
    at: Location,
    suffix: String,
    labels_before: Vec<String>,
    created: Mutex<Vec<Created>>,
}

#[derive(Deserialize)]
struct NodeId {
    node_id: String,
}

fn setting(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!("{name} is not set: run the sandbox tests with `task test:sandbox:github`")
    })
}

impl Sandbox {
    async fn new() -> Arc<Self> {
        let key_file = setting("FOURNIL_SANDBOX_GITHUB_PRIVATE_KEY_FILE");
        let forge = GithubForge::new(
            ForgeId("github".into()),
            &GithubSettings {
                web_url: "https://github.com".into(),
                api_url: "https://api.github.com".into(),
                app_id: setting("FOURNIL_SANDBOX_GITHUB_APP_ID").parse().unwrap(),
                private_key: Secret::new(std::fs::read_to_string(&key_file).unwrap()),
            },
            directory(),
        )
        .unwrap();
        let repo = RepoRef::new("github", &setting("FOURNIL_SANDBOX_GITHUB_REPO"));
        let at = forge.locate(&repo).unwrap();
        let labels_before = forge
            .api
            .list::<Label>(&at.owner, &format!("{}/labels", at.base))
            .await
            .unwrap()
            .into_iter()
            .map(|l| l.name)
            .collect();
        Arc::new(Self {
            forge,
            repo,
            at,
            suffix: Timestamp::now().as_millisecond().to_string(),
            labels_before,
            created: Mutex::default(),
        })
    }

    fn record(&self, created: Created) {
        self.created
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(created);
    }

    async fn ticket(&self) -> TicketId {
        let ticket = self
            .forge
            .create(&TicketDraft {
                repo: self.repo.clone(),
                title: format!("fournil sandbox test {}", self.suffix),
                description: "Created by the forge-github sandbox tests.".into(),
                acceptance_criteria: vec!["it is cleaned up".into()],
                depends_on: vec![],
            })
            .await
            .unwrap();
        self.record(Created::Issue(ticket.issue.0));
        ticket
    }

    async fn default_head(&self) -> CommitId {
        self.forge
            .repository(&self.repo)
            .await
            .unwrap()
            .default_head
    }

    /// The ticket's branch, one commit ahead of the default branch. The commit fails the
    /// sandbox's `pre-commit` check on purpose, so auto-merge can never merge it.
    async fn branch(&self, ticket: &TicketId) {
        let head = self.default_head().await;
        let branch = ticket.branch();
        self.forge
            .api
            .send_empty(
                &self.at.owner,
                Method::POST,
                &format!("{}/git/refs", self.at.base),
                Some(&json!({ "ref": format!("refs/heads/{branch}"), "sha": head.0 })),
            )
            .await
            .unwrap();
        self.record(Created::Branch(branch.clone()));
        self.forge
            .api
            .send_empty(
                &self.at.owner,
                Method::PUT,
                &format!("{}/contents/fournil-test-{}.txt", self.at.base, self.suffix),
                Some(&json!({
                    "message": "add a sandbox test file",
                    "content": STANDARD.encode("trailing whitespace fails pre-commit   \n"),
                    "branch": branch,
                })),
            )
            .await
            .unwrap();
    }

    async fn pull_request(&self, ticket: &TicketId) -> PullRequest {
        self.branch(ticket).await;
        let pull = self
            .forge
            .open_pull_request(
                ticket,
                &PullRequestDraft {
                    title: format!("fournil sandbox test {}", self.suffix),
                    body: "Opened by the forge-github sandbox tests.".into(),
                },
            )
            .await
            .unwrap();
        self.record(Created::Pull(pull.id.number));
        pull
    }

    /// The HTML GitHub renders a comment of the repository into.
    async fn render(&self, markdown: &str) -> String {
        let token = self.forge.api.token(&self.at.owner).await.unwrap();
        reqwest::Client::new()
            .post("https://api.github.com/markdown")
            .bearer_auth(token.expose())
            .header("User-Agent", "fournil-sandbox-tests")
            .json(&json!({ "text": markdown, "mode": "gfm", "context": self.repo.path }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    async fn wait_for_tracked(&self, ticket: &TicketId) -> Issue {
        let deadline = std::time::Instant::now() + LISTING_DEADLINE;
        loop {
            let issues = self.forge.tracked_issues(&self.repo).await.unwrap();
            if let Some(issue) = issues.into_iter().find(|i| i.ticket == *ticket) {
                return issue;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{ticket} still not listed"
            );
            tokio::time::sleep(LISTING_POLL).await;
        }
    }

    async fn wait_for_ci(
        &self,
        ticket: &TicketId,
        done: impl Fn(&CiStatus) -> bool,
    ) -> PullRequest {
        let deadline = std::time::Instant::now() + CI_DEADLINE;
        loop {
            let pull = self.forge.pull_request(ticket).await.unwrap().unwrap();
            if done(&pull.ci) {
                return pull;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "CI still {:?}",
                pull.ci
            );
            tokio::time::sleep(CI_POLL).await;
        }
    }

    async fn cleanup(&self) {
        let created =
            std::mem::take(&mut *self.created.lock().unwrap_or_else(PoisonError::into_inner));
        for item in created.iter().rev() {
            self.remove(item).await;
        }
        let labels: Vec<Label> = self
            .forge
            .api
            .list(&self.at.owner, &format!("{}/labels", self.at.base))
            .await
            .unwrap_or_default();
        for label in labels.iter().filter(|l| {
            TicketState::from_label(&l.name).is_some() && !self.labels_before.contains(&l.name)
        }) {
            let path = format!(
                "{}/labels/{}",
                self.at.base,
                crate::api::encode(&label.name)
            );
            let _ = self
                .forge
                .api
                .send_empty(&self.at.owner, Method::DELETE, &path, None)
                .await;
        }
    }

    /// Best effort: a failed removal must not hide the failure of the test itself.
    async fn remove(&self, item: &Created) {
        let api = &self.forge.api;
        let (owner, base) = (&self.at.owner, &self.at.base);
        let _ = match item {
            Created::Pull(number) => {
                api.send_empty(
                    owner,
                    Method::PATCH,
                    &format!("{base}/pulls/{number}"),
                    Some(&json!({ "state": "closed" })),
                )
                .await
            }
            Created::Branch(branch) => {
                api.send_empty(
                    owner,
                    Method::DELETE,
                    &format!("{base}/git/refs/heads/{branch}"),
                    None,
                )
                .await
            }
            Created::Issue(number) => self.remove_issue(*number).await,
        };
    }

    /// Deleting an issue takes the repository's admin; closing it as not planned is the
    /// fallback.
    async fn remove_issue(&self, number: u64) -> domain::ports::PortResult<()> {
        let api = &self.forge.api;
        let (owner, base) = (&self.at.owner, &self.at.base);
        let issue: NodeId = api.get(owner, &format!("{base}/issues/{number}")).await?;
        let deleted = api
            .graphql::<serde_json::Value>(
                owner,
                "mutation($id: ID!) { deleteIssue(input: { issueId: $id }) { clientMutationId } }",
                json!({ "id": issue.node_id }),
            )
            .await;
        if deleted.is_ok_and(|r| r.errors.is_empty()) {
            return Ok(());
        }
        api.send_empty(
            owner,
            Method::PATCH,
            &format!("{base}/issues/{number}"),
            Some(&json!({ "state": "closed", "state_reason": "not_planned" })),
        )
        .await
    }
}

/// Runs `test` against the sandbox, then removes what it created even when it panicked.
async fn run<F, Fut>(test: F)
where
    F: FnOnce(Arc<Sandbox>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let sandbox = Sandbox::new().await;
    let outcome = tokio::spawn(test(Arc::clone(&sandbox))).await;
    sandbox.cleanup().await;
    if let Err(error) = outcome {
        std::panic::resume_unwind(error.into_panic());
    }
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_tracks_a_labelled_issue_with_who_labelled_it() {
    run(|s| async move {
        let ticket = s.ticket().await;
        s.forge
            .set_state(&ticket, TicketState::Ready)
            .await
            .unwrap();

        let issue = s.wait_for_tracked(&ticket).await;

        assert_eq!(issue.state, TicketState::Ready);
        assert_eq!(issue.ready_by.map(|a| a.access), Some(Access::None));
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_replaces_the_state_label_with_exactly_one() {
    run(|s| async move {
        let ticket = s.ticket().await;
        s.forge
            .set_state(&ticket, TicketState::Ready)
            .await
            .unwrap();

        s.forge
            .set_state(&ticket, TicketState::Running)
            .await
            .unwrap();

        let labels: Vec<Label> = s
            .forge
            .api
            .list(
                &s.at.owner,
                &format!("{}/issues/{}/labels", s.at.base, ticket.issue),
            )
            .await
            .unwrap();
        let names: Vec<_> = labels.into_iter().map(|l| l.name).collect();
        assert_eq!(names, ["fournil::running"]);
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_reads_back_a_comment_it_posted() {
    run(|s| async move {
        let ticket = s.ticket().await;
        let posted = s.forge.comment(&ticket, "A question?").await.unwrap();

        let comments = s.forge.comments(&ticket, None).await.unwrap();

        assert_eq!(comments, std::slice::from_ref(&posted));
        assert_eq!(posted.author.access, Access::None);
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_reads_a_dependency_closed_as_not_planned() {
    run(|s| async move {
        let ticket = s.ticket().await;
        s.forge
            .api
            .send_empty(
                &s.at.owner,
                Method::PATCH,
                &format!("{}/issues/{}", s.at.base, ticket.issue),
                Some(&json!({ "state": "closed", "state_reason": "not_planned" })),
            )
            .await
            .unwrap();

        let status = s.forge.dependency(&ticket).await.unwrap();

        assert_eq!(status, DependencyStatus::NotPlanned);
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_opens_a_pull_request_waiting_on_its_required_checks() {
    run(|s| async move {
        let ticket = s.ticket().await;
        s.branch(&ticket).await;

        let pull = s
            .forge
            .open_pull_request(
                &ticket,
                &PullRequestDraft {
                    title: "fournil sandbox test".into(),
                    body: String::new(),
                },
            )
            .await
            .unwrap();

        s.record(Created::Pull(pull.id.number));
        assert_eq!(pull.state, domain::ports::forge::PullRequestState::Open);
        assert!(matches!(pull.ci, CiStatus::Pending { .. }), "{:?}", pull.ci);
        assert!(!pull.auto_merge);
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_posts_the_verdict_of_a_run_once_and_hides_its_marker() {
    run(|s| async move {
        let ticket = s.ticket().await;
        let pull = s.pull_request(&ticket).await;
        let first = RunId::generate();

        for run in [&first, &first, &RunId::generate()] {
            s.forge
                .post_verdict(&pull.id, run, &Verdict::Approve)
                .await
                .unwrap();
        }

        let comments: Vec<Comment> = s
            .forge
            .api
            .list(
                &s.at.owner,
                &format!("{}/issues/{}/comments", s.at.base, pull.id.number),
            )
            .await
            .unwrap();
        assert_eq!(comments.len(), 2);
        let rendered = s.render(comments[0].body.as_deref().unwrap()).await;
        assert!(rendered.contains("approved"), "{rendered}");
        assert!(!rendered.contains("fournil:verdict"), "{rendered}");
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_turns_auto_merge_on_and_off_while_a_pull_request_waits_for_its_checks() {
    run(|s| async move {
        let ticket = s.ticket().await;
        let pull = s.pull_request(&ticket).await;

        s.forge
            .enable_auto_merge(&pull.id, &pull.head)
            .await
            .unwrap();
        let on = s.forge.pull_request(&ticket).await.unwrap().unwrap();
        s.forge.disable_auto_merge(&pull.id).await.unwrap();

        let off = s.forge.pull_request(&ticket).await.unwrap().unwrap();
        assert_eq!((on.auto_merge, off.auto_merge), (true, false));
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_refuses_auto_merge_on_an_unexpected_head() {
    run(|s| async move {
        let ticket = s.ticket().await;
        let pull = s.pull_request(&ticket).await;
        let base = s.default_head().await;
        let node = s.forge.pull(&s.at, pull.id.number).await.unwrap().node_id;

        // Past the adapter's own check, to see GitHub's.
        let response = s
            .forge
            .api
            .graphql::<serde_json::Value>(
                &s.at.owner,
                crate::change_requests::ENABLE_AUTO_MERGE,
                json!({ "id": node, "method": "SQUASH", "head": base }),
            )
            .await
            .unwrap();

        assert!(!response.errors.is_empty());
        let pull = s.forge.pull_request(&ticket).await.unwrap().unwrap();
        assert!(!pull.auto_merge);
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub and waits for a CI run: task test:sandbox:github"]
async fn sandbox_reads_the_log_of_a_failing_check() {
    run(|s| async move {
        let ticket = s.ticket().await;
        s.pull_request(&ticket).await;
        let pull = s.wait_for_ci(&ticket, |ci| *ci == CiStatus::Red).await;

        let failures = s.forge.ci_failures(&pull.id).await.unwrap();

        let pre_commit = failures.iter().find(|f| f.check == "pre-commit").unwrap();
        assert!(pre_commit.log.contains("trailing"), "{}", pre_commit.log);
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub and waits for a CI run: task test:sandbox:github"]
async fn sandbox_reruns_a_red_ci() {
    run(|s| async move {
        let ticket = s.ticket().await;
        s.pull_request(&ticket).await;
        let pull = s.wait_for_ci(&ticket, |ci| *ci == CiStatus::Red).await;

        s.forge.rerun_ci(&pull.id).await.unwrap();

        s.wait_for_ci(&ticket, |ci| matches!(ci, CiStatus::Pending { .. }))
            .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_reads_a_repository_with_a_required_check() {
    run(|s| async move {
        let info = s.forge.repository(&s.repo).await.unwrap();

        assert_eq!(info.repo, s.repo);
        assert_eq!(info.default_branch, "main");
        assert!(info.required_check);
    })
    .await;
}

#[tokio::test]
#[ignore = "calls GitHub: task test:sandbox:github"]
async fn sandbox_lists_the_repositories_of_its_owner() {
    run(|s| async move {
        let owner = s.at.owner.clone();

        let infos = s
            .forge
            .repositories(&ForgeId("github".into()), &owner)
            .await
            .unwrap();

        assert!(infos.iter().any(|i| i.repo == s.repo));
    })
    .await;
}
