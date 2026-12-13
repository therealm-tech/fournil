//! The GitLab sandbox. fournil and the person share the token in `GITLAB_TOKEN`: fournil tells
//! its own comments apart by their hidden marker.

use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::sandbox::{
    Created, ForgeSection, IssueView, Ledger, Pull, PullState, Sandbox, setting, setting_or,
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
            url: setting_or("FOURNIL_E2E_GITLAB_URL", "https://gitlab.com"),
            project: setting_or("FOURNIL_E2E_GITLAB_PROJECT", "gleroy/fournil-sandbox"),
            created: Ledger::default(),
        }
    }

    /// One call to the project's API, retried on a server error or a rate limit.
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!(
            "{}/api/v4/projects/{}/{path}",
            self.url,
            self.project.replace('/', "%2F")
        );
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
}

fn encode(name: &str) -> String {
    name.replace('/', "%2F")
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
            id: "gitlab",
            table: format!(
                "kind = \"gitlab\"\nurl = \"{}\"\ntoken_file = \"{}\"\n",
                self.url,
                token_file.display()
            ),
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
        let request = requests.as_array()?.first()?;
        let number = request["iid"].as_u64()?;
        self.created.record(Created::Pull {
            number,
            branch: branch.to_owned(),
        });
        let state = match request["state"].as_str() {
            Some("opened") => PullState::Open,
            Some("merged") => PullState::Merged,
            _ => PullState::Closed,
        };
        Some(Pull { number, state })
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

    async fn milestone_open(&self, milestone: u64) -> bool {
        self.ok(Method::GET, &format!("milestones/{milestone}"), None)
            .await["state"]
            == "active"
    }

    async fn release(&self, tag: &str) -> Option<String> {
        self.created.record(Created::Release(tag.to_owned()));
        let (status, release) = self
            .call(Method::GET, &format!("releases/{}", encode(tag)), None)
            .await;
        status.is_success().then(|| {
            release["_links"]["self"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
    }

    async fn clean_up(&self) {
        for created in self.created.take().into_iter().rev() {
            match created {
                Created::Release(tag) => {
                    self.call(Method::DELETE, &format!("releases/{}", encode(&tag)), None)
                        .await;
                    self.call(
                        Method::DELETE,
                        &format!("repository/tags/{}", encode(&tag)),
                        None,
                    )
                    .await;
                }
                Created::Pull { number, branch } => {
                    self.call(Method::DELETE, &format!("merge_requests/{number}"), None)
                        .await;
                    self.call(
                        Method::DELETE,
                        &format!("repository/branches/{}", encode(&branch)),
                        None,
                    )
                    .await;
                }
                Created::Issue(iid) => {
                    self.call(Method::DELETE, &format!("issues/{iid}"), None)
                        .await;
                    self.call(
                        Method::DELETE,
                        &format!("repository/branches/{}", encode(&format!("fournil/{iid}"))),
                        None,
                    )
                    .await;
                }
                Created::Milestone(id) => {
                    self.call(Method::DELETE, &format!("milestones/{id}"), None)
                        .await;
                }
            }
        }
    }
}
