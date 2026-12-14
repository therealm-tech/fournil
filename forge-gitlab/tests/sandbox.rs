//! Runs the adapter against a real GitLab project, `gleroy/fournil-sandbox` on gitlab.com by
//! default. Ignored unless asked for: `task test:sandbox:gitlab`. Each test removes what it creates,
//! failing or not, and walks a whole scenario: one behaviour per test would multiply the setup
//! against a rate-limited forge.

use std::future::Future;
use std::time::Duration;

use domain::outcome::Verdict;
use domain::ports::forge::{
    ChangeRequests, CiStatus, PullRequestDraft, PullRequestId, PullRequestState, ReleaseDraft,
    Releases, Repositories, Tickets,
};
use domain::repo::{ForgeDirectory, ForgeId, ForgeKind, RepoRef};
use domain::run::{CommitId, RunId};
use domain::secret::Secret;
use domain::ticket::{Access, DependencyStatus, IssueNumber, TicketDraft, TicketId, TicketState};
use forge_gitlab::GitlabForge;
use serde_json::{Value, json};

const FORGE: &str = "gitlab";

/// How long the sandbox's CI may take to fail the commit the merge request test pushes.
const CI_DEADLINE: Duration = Duration::from_mins(15);
const CI_POLL: Duration = Duration::from_secs(20);

/// gitlab.com's free plan resets its request budget every minute.
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(30);

struct Sandbox {
    url: String,
    project: String,
    token: Secret,
    http: reqwest::Client,
}

impl Sandbox {
    fn from_env() -> Self {
        let token = std::env::var("GITLAB_TOKEN")
            .expect("GITLAB_TOKEN holds a token with the api scope on the sandbox project");
        Self {
            url: std::env::var("FOURNIL_SANDBOX_GITLAB_URL")
                .unwrap_or_else(|_| "https://gitlab.com".into()),
            project: std::env::var("FOURNIL_SANDBOX_GITLAB_PROJECT")
                .unwrap_or_else(|_| "gleroy/fournil-sandbox".into()),
            token: Secret::new(token),
            http: reqwest::Client::new(),
        }
    }

    fn forge(&self) -> GitlabForge {
        let directory =
            ForgeDirectory::default().with(&ForgeId(FORGE.into()), ForgeKind::Gitlab, &self.url);
        GitlabForge::new(
            ForgeId(FORGE.into()),
            &self.url,
            self.token.clone(),
            directory,
        )
        .unwrap()
    }

    fn repo(&self) -> RepoRef {
        RepoRef::new(FORGE, &self.project)
    }

    fn ticket(&self, iid: u64) -> TicketId {
        TicketId {
            repo: self.repo(),
            issue: IssueNumber(iid),
        }
    }

    /// A call to the project's API, for what the adapter does not do: setting up and tearing
    /// down.
    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Value {
        let project = self.project.replace('/', "%2F");
        let url = format!("{}/api/v4/projects/{project}/{path}", self.url);
        let mut attempts = 0;
        let response = loop {
            let mut request = self
                .http
                .request(method.clone(), &url)
                .header("PRIVATE-TOKEN", self.token.expose());
            if let Some(body) = &body {
                request = request.json(body);
            }
            let response = request.send().await.unwrap();
            attempts += 1;
            if response.status() != reqwest::StatusCode::TOO_MANY_REQUESTS || attempts == 5 {
                break response;
            }
            tokio::time::sleep(RATE_LIMIT_WAIT).await;
        };
        let status = response.status();
        let text = response.text().await.unwrap();
        assert!(
            status.is_success() || status == reqwest::StatusCode::NOT_FOUND,
            "{method} {path}: {status} {text}"
        );
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// The HTML GitLab renders a comment of the project into.
    async fn render(&self, markdown: &str) -> String {
        let response = self
            .http
            .post(format!("{}/api/v4/markdown", self.url))
            .header("PRIVATE-TOKEN", self.token.expose())
            .json(&json!({"text": markdown, "gfm": true, "project": self.project}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        response.json::<Value>().await.unwrap()["html"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        self.call(reqwest::Method::POST, path, Some(body)).await
    }

    async fn get(&self, path: &str) -> Value {
        self.call(reqwest::Method::GET, path, None).await
    }

    async fn delete(&self, path: &str) {
        self.call(reqwest::Method::DELETE, path, None).await;
    }

    async fn label_names(&self) -> Vec<String> {
        let labels = self.get("labels?per_page=100").await;
        labels
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l["name"].as_str().map(str::to_owned))
            .collect()
    }
}

/// Runs `body`, then `cleanup` whatever happened, then fails if `body` did.
async fn with_cleanup<B, C>(body: B, cleanup: C)
where
    B: Future<Output = ()> + Send + 'static,
    C: Future<Output = ()>,
{
    let outcome = tokio::spawn(body).await;
    cleanup.await;
    if let Err(error) = outcome {
        std::panic::resume_unwind(error.into_panic());
    }
}

fn unique() -> String {
    jiff::Timestamp::now().as_millisecond().to_string()
}

#[tokio::test]
#[ignore = "calls a real GitLab: task test:sandbox:gitlab"]
async fn walks_an_issue_through_its_labels_comments_and_milestone() {
    let sandbox = Sandbox::from_env();
    let labels_before = sandbox.label_names().await;
    let title = format!("0.0.0-fournil-test.{}", unique());
    let milestone = sandbox.post("milestones", json!({"title": title})).await;
    let milestone_id = milestone["id"].as_u64().unwrap();
    let issue = std::sync::Arc::new(std::sync::Mutex::new(None::<u64>));

    let created = issue.clone();
    let body = async move {
        let sandbox = Sandbox::from_env();
        let forge = sandbox.forge();
        let repo = sandbox.repo();
        let draft = TicketDraft {
            repo: repo.clone(),
            title: "fournil live test".into(),
            description: "Opened by forge-gitlab's live tests.".into(),
            acceptance_criteria: vec!["the test removes it".into()],
            milestone: title.clone(),
            depends_on: vec![],
        };

        let ticket = forge.create(&draft).await.unwrap();
        *created.lock().unwrap() = Some(ticket.issue.0);
        forge.set_state(&ticket, TicketState::Ready).await.unwrap();
        let ready = forge.tracked_issues(&repo).await.unwrap();
        let mine = ready.iter().find(|i| i.ticket == ticket).unwrap();
        assert_eq!(mine.state, TicketState::Ready);
        assert_eq!(
            mine.ready_by.as_ref().map(|a| a.access),
            Some(Access::Admin)
        );
        assert!(mine.ready_at.is_some());
        let milestone = mine.milestone.as_ref().unwrap();
        assert_eq!(
            (milestone.title.as_str(), milestone.open_issues),
            (title.as_str(), 1)
        );

        forge.set_state(&ticket, TicketState::Queued).await.unwrap();
        let labels = sandbox.get(&format!("issues/{}", ticket.issue)).await["labels"].clone();
        assert_eq!(labels, json!(["fournil::queued"]));

        let posted = forge.comment(&ticket, "A question?").await.unwrap();
        let comments = forge.comments(&ticket, None).await.unwrap();
        assert_eq!(comments.last().map(|c| c.id), Some(posted.id));
        let later = forge
            .comments(&ticket, Some(posted.created_at))
            .await
            .unwrap();
        assert!(later.is_empty(), "{later:?}");

        assert_eq!(
            forge.dependency(&ticket).await.unwrap(),
            DependencyStatus::Open
        );
        forge.close(&ticket).await.unwrap();
        assert_eq!(
            forge.dependency(&ticket).await.unwrap(),
            DependencyStatus::Closed
        );

        forge.close_milestone(&repo, milestone.id).await.unwrap();
        let milestones = forge.milestones(&repo).await.unwrap();
        let closed = milestones.iter().find(|m| m.title == title).unwrap();
        assert_eq!((closed.open, closed.closed_issues), (false, 1));
    };

    let cleanup = async {
        let created = *issue.lock().unwrap();
        if let Some(iid) = created {
            sandbox.delete(&format!("issues/{iid}")).await;
        }
        sandbox.delete(&format!("milestones/{milestone_id}")).await;
        for label in sandbox.label_names().await {
            if label.starts_with("fournil::") && !labels_before.contains(&label) {
                sandbox
                    .delete(&format!("labels/{}", label.replace(':', "%3A")))
                    .await;
            }
        }
    };
    with_cleanup(body, cleanup).await;
}

/// Two review runs, the first one publishing twice: one comment each, its marker unseen.
async fn assert_posts_each_verdict_once(sandbox: &Sandbox, merge_request: &PullRequestId) {
    let forge = sandbox.forge();
    let first = RunId::generate();
    for run in [&first, &first, &RunId::generate()] {
        forge
            .post_verdict(merge_request, run, &Verdict::Approve)
            .await
            .unwrap();
    }

    let notes = sandbox
        .get(&format!("merge_requests/{}/notes", merge_request.number))
        .await;
    let verdicts: Vec<&str> = notes
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["body"].as_str())
        .filter(|body| body.contains("fournil:verdict"))
        .collect();
    assert_eq!(verdicts.len(), 2);
    let shown = without_html_comments(&sandbox.render(verdicts[0]).await);
    assert!(shown.contains("approved"), "{shown}");
    assert!(!shown.contains("fournil:verdict"), "{shown}");
}

/// What a browser displays of `html`: GitLab's renderer keeps the comments in it.
fn without_html_comments(html: &str) -> String {
    let mut parts = html.split("<!--");
    let mut shown = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        shown.push_str(part.split_once("-->").map_or("", |(_, after)| after));
    }
    shown
}

#[tokio::test]
#[ignore = "calls a real GitLab: task test:sandbox:gitlab"]
async fn follows_a_merge_request_to_its_red_ci_and_its_failing_logs() {
    let sandbox = Sandbox::from_env();
    let issue = sandbox
        .post(
            "issues",
            json!({"title": "fournil live test: merge request"}),
        )
        .await;
    let iid = issue["iid"].as_u64().unwrap();
    let ticket = sandbox.ticket(iid);
    let branch = ticket.branch();
    sandbox
        .post(
            "repository/commits",
            json!({
                "branch": branch,
                "start_branch": "main",
                "commit_message": "add a failing test",
                "actions": [{
                    "action": "create",
                    "file_path": "tests/test_fournil_live.py",
                    "content": "def test_fournil_live_fails() -> None:\n    assert 1 == 2\n",
                }],
            }),
        )
        .await;
    let merge_request = std::sync::Arc::new(std::sync::Mutex::new(None::<u64>));

    let opened = merge_request.clone();
    let body = async move {
        let sandbox = Sandbox::from_env();
        let forge = sandbox.forge();
        let draft = PullRequestDraft {
            title: "fournil live test".into(),
            body: format!("Closes #{iid}"),
        };

        let pull_request = forge.open_pull_request(&ticket, &draft).await.unwrap();
        *opened.lock().unwrap() = Some(pull_request.id.number);
        assert_eq!(pull_request.state, PullRequestState::Open);
        assert!(
            matches!(pull_request.ci, CiStatus::Pending { .. }),
            "{:?}",
            pull_request.ci
        );
        let again = forge.open_pull_request(&ticket, &draft).await.unwrap();
        assert_eq!(again.id, pull_request.id);
        let described = forge.pull_request_body(&pull_request.id).await.unwrap();
        assert_eq!(described, draft.body);

        assert_posts_each_verdict_once(&sandbox, &pull_request.id).await;

        forge.enable_auto_merge(&pull_request.id).await.unwrap();
        let armed = forge.pull_request(&ticket).await.unwrap().unwrap();
        assert!(armed.auto_merge);

        let deadline = std::time::Instant::now() + CI_DEADLINE;
        let mut red = armed;
        while red.ci != CiStatus::Red {
            assert!(
                std::time::Instant::now() < deadline,
                "CI still {:?}",
                red.ci
            );
            tokio::time::sleep(CI_POLL).await;
            red = forge.pull_request(&ticket).await.unwrap().unwrap();
        }
        let failures = forge.ci_failures(&red.id).await.unwrap();
        let test = failures.iter().find(|f| f.check == "test").unwrap();
        assert!(test.log.contains("test_fournil_live_fails"), "{}", test.log);

        forge.rerun_ci(&red.id).await.unwrap();
    };

    let cleanup = async {
        let opened = *merge_request.lock().unwrap();
        if let Some(number) = opened {
            sandbox.delete(&format!("merge_requests/{number}")).await;
        }
        let encoded = branch.replace('/', "%2F");
        let pipelines = sandbox.get(&format!("pipelines?ref={encoded}")).await;
        for pipeline in pipelines.as_array().into_iter().flatten() {
            sandbox
                .delete(&format!("pipelines/{}", pipeline["id"]))
                .await;
        }
        sandbox
            .delete(&format!("repository/branches/{encoded}"))
            .await;
        sandbox.delete(&format!("issues/{iid}")).await;
    };
    with_cleanup(body, cleanup).await;
}

#[tokio::test]
#[ignore = "calls a real GitLab: task test:sandbox:gitlab"]
async fn tags_and_publishes_a_release_once() {
    let sandbox = Sandbox::from_env();
    let tag = format!("v0.0.0-fournil-test.{}", unique());

    let release_tag = tag.clone();
    let body = async move {
        let sandbox = Sandbox::from_env();
        let forge = sandbox.forge();
        let repo = sandbox.repo();
        let info = forge.repository(&repo).await.unwrap();
        let draft = ReleaseDraft {
            tag: release_tag.clone(),
            target: info.default_head.clone(),
            notes: "Published by forge-gitlab's live tests.".into(),
        };

        assert_eq!(forge.tag(&repo, &release_tag).await.unwrap(), None);
        let url = forge.publish_release(&repo, &draft).await.unwrap();
        assert_eq!(forge.publish_release(&repo, &draft).await.unwrap(), url);
        assert_eq!(
            forge.tag(&repo, &release_tag).await.unwrap(),
            Some(info.default_head.clone())
        );
        let since = forge
            .merged_pull_requests(&repo, Some(release_tag.clone()))
            .await
            .unwrap();
        assert!(since.is_empty(), "{since:?}");
    };

    let cleanup = async {
        let encoded = tag.replace('/', "%2F");
        let pipelines = sandbox.get(&format!("pipelines?ref={encoded}")).await;
        for pipeline in pipelines.as_array().into_iter().flatten() {
            sandbox
                .delete(&format!("pipelines/{}", pipeline["id"]))
                .await;
        }
        sandbox.delete(&format!("releases/{encoded}")).await;
        sandbox.delete(&format!("repository/tags/{encoded}")).await;
    };
    with_cleanup(body, cleanup).await;
}

#[tokio::test]
#[ignore = "calls a real GitLab: task test:sandbox:gitlab"]
async fn reads_the_project_its_history_and_its_ci() {
    let sandbox = Sandbox::from_env();
    let forge = sandbox.forge();
    let repo = sandbox.repo();

    let info = forge.repository(&repo).await.unwrap();
    let namespace = sandbox.project.rsplit_once('/').unwrap().0;
    let listed = forge
        .repositories(&ForgeId(FORGE.into()), namespace)
        .await
        .unwrap();
    let merged = forge.merged_pull_requests(&repo, None).await.unwrap();
    let first = PullRequestId {
        repo: repo.clone(),
        number: merged[0].number,
    };
    let landed = forge.merge_commit(&first).await.unwrap();
    let ci = forge.commit_ci(&repo, &info.default_head).await.unwrap();
    let remote = forge.remote(&repo).await.unwrap();

    assert_eq!(info.default_branch, "main");
    assert!(info.required_check);
    assert!(listed.iter().any(|r| r.repo == repo));
    assert!(landed.is_some_and(|CommitId(sha)| sha.len() == 40));
    assert_eq!(ci, CiStatus::Green);
    let pushes = std::process::Command::new("git")
        .args(["ls-remote", "--heads"])
        .arg(remote.url.replacen(
            "https://",
            &format!("https://{}:{}@", remote.username, remote.token.expose()),
            1,
        ))
        .output()
        .unwrap();
    assert!(
        pushes.status.success(),
        "git could not authenticate with the remote"
    );
}
