//! The GitLab sandbox. fournil and the person share the token in `GITLAB_TOKEN`: fournil tells
//! its own comments apart by their hidden marker.

use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use domain::config::ForgeConfig;
use domain::repo::ForgeId;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::sandbox::{
    Cleanup, Created, ForgeSection, IssueView, Ledger, Pull, PullState, Sandbox, setting,
    setting_or,
};

/// gitlab.com's free plan resets its request budget every minute.
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(30);

pub struct Gitlab {
    http: reqwest::Client,
    token: String,
    url: String,
    project: String,
    created: Ledger,
}

impl Gitlab {
    pub fn from_env() -> Self {
        Self {
            http: reqwest::Client::builder()
                .user_agent("fournil-e2e")
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap(),
            token: setting("GITLAB_TOKEN"),
            url: setting_or("FOURNIL_SANDBOX_GITLAB_URL", "https://gitlab.com"),
            project: setting_or("FOURNIL_SANDBOX_GITLAB_PROJECT", "gleroy/fournil-sandbox"),
            created: Ledger::default(),
        }
    }

    /// One call to the project's API, retried on a server error or a rate limit.
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!(
            "{}/api/v4/projects/{}",
            self.url,
            self.project.replace('/', "%2F")
        );
        let url = if path.is_empty() {
            url
        } else {
            format!("{url}/{path}")
        };
        let mut attempts = 0;
        loop {
            let mut request = self
                .http
                .request(method.clone(), &url)
                .header("PRIVATE-TOKEN", &self.token);
            if let Some(body) = &body {
                request = request.json(body);
            }
            attempts += 1;
            match request.send().await {
                Ok(response) if response.status() == StatusCode::TOO_MANY_REQUESTS => {
                    tokio::time::sleep(RATE_LIMIT_WAIT).await;
                }
                Ok(response) if !response.status().is_server_error() || attempts == 3 => {
                    let status = response.status();
                    let value = response.json().await.unwrap_or(Value::Null);
                    return (status, value);
                }
                Ok(_) => tokio::time::sleep(Duration::from_secs(5)).await,
                Err(error) => {
                    assert!(attempts < 3, "{method} {url}: {error}");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    }

    async fn ok(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let (status, value) = self.call(method.clone(), path, body).await;
        assert!(status.is_success(), "{method} {path}: {status} {value}");
        value
    }

    async fn close_if_open(&self, path: &str) {
        let (_, value) = self.call(Method::GET, path, None).await;
        if value["state"] == "opened" || value["state"] == "active" {
            self.call(Method::PUT, path, Some(json!({ "state_event": "close" })))
                .await;
        }
    }

    async fn delete_branch(&self, branch: &str) {
        self.call(
            Method::DELETE,
            &format!("repository/branches/{}", encode(branch)),
            None,
        )
        .await;
    }

    /// The default branch's last pipeline, when it did not succeed.
    async fn red_pipeline(&self) -> Option<String> {
        let project = self.ok(Method::GET, "", None).await;
        let branch = project["default_branch"].as_str().unwrap_or("main");
        let pipelines = self
            .ok(
                Method::GET,
                &format!("pipelines?ref={}&per_page=1", encode(branch)),
                None,
            )
            .await;
        let status = pipelines.as_array()?.first()?["status"].clone();
        (status != "success").then(|| format!("the last pipeline of {branch} is {status}"))
    }
}

fn encode(name: &str) -> String {
    name.replace('/', "%2F")
}

fn pull(value: &Value) -> Option<Pull> {
    let state = match value["state"].as_str() {
        Some("opened") => PullState::Open,
        Some("merged") => PullState::Merged,
        _ => PullState::Closed,
    };
    Some(Pull {
        number: value["iid"].as_u64()?,
        state,
        url: value["web_url"].as_str()?.to_owned(),
        body: value["description"].as_str().unwrap_or_default().to_owned(),
        merged_at: value["merged_at"].as_str().and_then(|t| t.parse().ok()),
    })
}

fn labelled_fournil(value: &Value) -> bool {
    value["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|l| l.as_str().is_some_and(|n| n.starts_with("fournil::")))
}

impl Sandbox for Gitlab {
    fn forge(&self, secrets: &Path) -> ForgeSection {
        let token_file = secrets.join("gitlab-token");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&token_file)
            .unwrap();
        std::io::Write::write_all(&mut file, self.token.as_bytes()).unwrap();
        ForgeSection {
            id: ForgeId("gitlab".to_owned()),
            config: ForgeConfig::Gitlab {
                url: self.url.clone(),
                token_file,
            },
            path: self.project.clone(),
        }
    }

    async fn create_milestone(&self, title: &str) -> u64 {
        let milestone = self
            .ok(Method::POST, "milestones", Some(json!({ "title": title })))
            .await;
        let id = milestone["id"].as_u64().unwrap();
        self.created.record(Created::Milestone(id));
        id
    }

    async fn create_issue(&self, title: &str, body: &str, milestone: u64) -> u64 {
        let issue = self
            .ok(
                Method::POST,
                "issues",
                Some(json!({ "title": title, "description": body, "milestone_id": milestone })),
            )
            .await;
        let iid = issue["iid"].as_u64().unwrap();
        self.created.record(Created::Issue(iid));
        iid
    }

    async fn add_label(&self, issue: u64, label: &str) {
        self.ok(
            Method::PUT,
            &format!("issues/{issue}"),
            Some(json!({ "add_labels": label })),
        )
        .await;
    }

    async fn remove_labels(&self, issue: u64) {
        self.call(
            Method::PUT,
            &format!("issues/{issue}"),
            Some(json!({ "labels": "" })),
        )
        .await;
    }

    fn issue_url(&self, issue: u64) -> String {
        format!("{}/{}/-/issues/{issue}", self.url, self.project)
    }

    async fn close_issue_not_planned(&self, issue: u64) {
        self.ok(
            Method::PUT,
            &format!("issues/{issue}"),
            Some(json!({ "state_event": "close" })),
        )
        .await;
    }

    async fn close_milestone(&self, milestone: u64) {
        self.ok(
            Method::PUT,
            &format!("milestones/{milestone}"),
            Some(json!({ "state_event": "close" })),
        )
        .await;
    }

    async fn issue(&self, issue: u64) -> IssueView {
        let issue = self.ok(Method::GET, &format!("issues/{issue}"), None).await;
        IssueView {
            open: issue["state"] == "opened",
            labels: issue["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l.as_str().map(str::to_owned))
                .collect(),
        }
    }

    async fn comments(&self, issue: u64) -> Vec<String> {
        self.ok(
            Method::GET,
            &format!("issues/{issue}/notes?sort=asc&per_page=100"),
            None,
        )
        .await
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["system"] != true)
        .filter_map(|n| n["body"].as_str().map(str::to_owned))
        .collect()
    }

    async fn comment(&self, issue: u64, body: &str) {
        self.ok(
            Method::POST,
            &format!("issues/{issue}/notes"),
            Some(json!({ "body": body })),
        )
        .await;
    }

    async fn pull_request(&self, branch: &str) -> Option<Pull> {
        let requests = self
            .ok(
                Method::GET,
                &format!("merge_requests?state=all&source_branch={}", encode(branch)),
                None,
            )
            .await;
        let pull = pull(requests.as_array()?.first()?)?;
        self.created.record(Created::Pull {
            number: pull.number,
            branch: branch.to_owned(),
        });
        Some(pull)
    }

    async fn try_merge(&self, number: u64) -> bool {
        let (status, value) = self
            .call(Method::PUT, &format!("merge_requests/{number}/merge"), None)
            .await;
        match status {
            s if s.is_success() => true,
            StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::NOT_ACCEPTABLE
            | StatusCode::CONFLICT
            | StatusCode::UNPROCESSABLE_ENTITY => false,
            _ => panic!("merging !{number}: {status} {value}"),
        }
    }

    async fn close_pull(&self, number: u64) {
        self.ok(
            Method::PUT,
            &format!("merge_requests/{number}"),
            Some(json!({ "state_event": "close" })),
        )
        .await;
    }

    async fn release(&self, tag: &str) -> Option<String> {
        let (status, release) = self
            .call(Method::GET, &format!("releases/{}", encode(tag)), None)
            .await;
        if !status.is_success() {
            return None;
        }
        self.created.record(Created::Release(tag.to_owned()));
        Some(
            release["description"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    }

    async fn busy(&self) -> Vec<String> {
        let issues = self
            .ok(Method::GET, "issues?state=opened&per_page=100", None)
            .await;
        let requests = self
            .ok(
                Method::GET,
                "merge_requests?state=opened&per_page=100",
                None,
            )
            .await;
        let milestones = self
            .ok(Method::GET, "milestones?state=active&per_page=100", None)
            .await;
        let issues = issues
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| labelled_fournil(i))
            .map(|i| format!("the issue #{} {}", i["iid"], i["title"]));
        let requests = requests
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| {
                r["source_branch"]
                    .as_str()
                    .is_some_and(|b| b.starts_with("fournil/"))
            })
            .map(|r| format!("the merge request !{} on {}", r["iid"], r["source_branch"]));
        let milestones = milestones
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| format!("the milestone {}", m["title"]));
        issues
            .chain(requests)
            .chain(milestones)
            .chain(self.red_pipeline().await)
            .map(|found| format!("{}: {found}", self.project))
            .collect()
    }

    async fn clean_up(&self, keep: Cleanup) {
        for created in self.created.take().into_iter().rev() {
            match (created, keep) {
                (Created::Pull { number, branch }, Cleanup::History) => {
                    self.close_if_open(&format!("merge_requests/{number}"))
                        .await;
                    self.delete_branch(&branch).await;
                }
                (Created::Pull { number, branch }, Cleanup::Nothing) => {
                    self.call(Method::DELETE, &format!("merge_requests/{number}"), None)
                        .await;
                    self.delete_branch(&branch).await;
                }
                (Created::Issue(iid), Cleanup::History) => {
                    self.remove_labels(iid).await;
                    self.close_if_open(&format!("issues/{iid}")).await;
                    self.delete_branch(&format!("fournil/{iid}")).await;
                }
                (Created::Issue(iid), Cleanup::Nothing) => {
                    self.call(Method::DELETE, &format!("issues/{iid}"), None)
                        .await;
                    self.delete_branch(&format!("fournil/{iid}")).await;
                }
                (Created::Milestone(id), Cleanup::History) => {
                    self.close_if_open(&format!("milestones/{id}")).await;
                }
                (Created::Milestone(id), Cleanup::Nothing) => {
                    self.call(Method::DELETE, &format!("milestones/{id}"), None)
                        .await;
                }
                (Created::Release(_), Cleanup::History) => {}
                (Created::Release(tag), Cleanup::Nothing) => {
                    self.call(Method::DELETE, &format!("releases/{}", encode(&tag)), None)
                        .await;
                    self.call(
                        Method::DELETE,
                        &format!("repository/tags/{}", encode(&tag)),
                        None,
                    )
                    .await;
                }
            }
        }
    }
}
