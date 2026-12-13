//! The GitHub sandbox: fournil acts as the GitHub App, the person through their own token.

use std::path::Path;
use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::sandbox::{
    Created, ForgeSection, IssueView, Ledger, Pull, PullState, Sandbox, setting, setting_or,
};

pub struct Github {
    http: reqwest::Client,
    token: String,
    repo: String,
    app_id: String,
    private_key_file: String,
    created: Ledger,
}

impl Github {
    pub fn from_env() -> Self {
        Self {
            http: reqwest::Client::builder()
                .user_agent("fournil-e2e")
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap(),
            token: setting("FOURNIL_E2E_GITHUB_TOKEN"),
            repo: setting_or("FOURNIL_E2E_GITHUB_REPO", "therealm-tech/fournil-sandbox"),
            app_id: setting("FOURNIL_E2E_GITHUB_APP_ID"),
            private_key_file: setting("FOURNIL_E2E_GITHUB_PRIVATE_KEY_FILE"),
            created: Ledger::default(),
        }
    }

    /// One call to the repository's REST API, retried on a server error.
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!("https://api.github.com/repos/{}/{path}", self.repo);
        let mut attempts = 0;
        loop {
            let mut request = self
                .http
                .request(method.clone(), &url)
                .bearer_auth(&self.token)
                .header("Accept", "application/vnd.github+json");
            if let Some(body) = &body {
                request = request.json(body);
            }
            attempts += 1;
            match request.send().await {
                Ok(response) if !response.status().is_server_error() || attempts == 3 => {
                    let status = response.status();
                    let value = response.json().await.unwrap_or(Value::Null);
                    return (status, value);
                }
                Ok(_) => {}
                Err(error) => assert!(attempts < 3, "{method} {url}: {error}"),
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    async fn ok(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let (status, value) = self.call(method.clone(), path, body).await;
        assert!(status.is_success(), "{method} {path}: {status} {value}");
        value
    }

    fn owner(&self) -> &str {
        self.repo.split_once('/').map_or("", |(owner, _)| owner)
    }
}

impl Sandbox for Github {
    fn forge(&self, _secrets: &Path) -> ForgeSection {
        ForgeSection {
            id: "github",
            table: format!(
                "kind = \"github\"\napp_id = {}\nprivate_key_file = \"{}\"\n",
                self.app_id, self.private_key_file
            ),
            path: self.repo.clone(),
        }
    }

    async fn create_milestone(&self, title: &str) -> u64 {
        let milestone = self
            .ok(Method::POST, "milestones", Some(json!({ "title": title })))
            .await;
        let number = milestone["number"].as_u64().unwrap();
        self.created.record(Created::Milestone(number));
        number
    }

    async fn create_issue(&self, title: &str, body: &str, milestone: u64) -> u64 {
        let issue = self
            .ok(
                Method::POST,
                "issues",
                Some(json!({ "title": title, "body": body, "milestone": milestone })),
            )
            .await;
        let number = issue["number"].as_u64().unwrap();
        self.created.record(Created::Issue(number));
        number
    }

    async fn add_label(&self, issue: u64, label: &str) {
        self.ok(
            Method::POST,
            &format!("issues/{issue}/labels"),
            Some(json!({ "labels": [label] })),
        )
        .await;
    }

    async fn remove_labels(&self, issue: u64) {
        self.call(Method::DELETE, &format!("issues/{issue}/labels"), None)
            .await;
    }

    async fn issue(&self, issue: u64) -> IssueView {
        let issue = self.ok(Method::GET, &format!("issues/{issue}"), None).await;
        IssueView {
            open: issue["state"] == "open",
            labels: issue["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["name"].as_str().map(str::to_owned))
                .collect(),
        }
    }

    async fn comments(&self, issue: u64) -> Vec<String> {
        self.ok(
            Method::GET,
            &format!("issues/{issue}/comments?per_page=100"),
            None,
        )
        .await
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["body"].as_str().map(str::to_owned))
        .collect()
    }

    async fn comment(&self, issue: u64, body: &str) {
        self.ok(
            Method::POST,
            &format!("issues/{issue}/comments"),
            Some(json!({ "body": body })),
        )
        .await;
    }

    async fn pull_request(&self, branch: &str) -> Option<Pull> {
        let pulls = self
            .ok(
                Method::GET,
                &format!("pulls?state=all&head={}:{branch}", self.owner()),
                None,
            )
            .await;
        let pull = pulls.as_array()?.first()?;
        let number = pull["number"].as_u64()?;
        self.created.record(Created::Pull {
            number,
            branch: branch.to_owned(),
        });
        let state = match (pull["state"].as_str(), pull["merged_at"].is_null()) {
            (Some("open"), _) => PullState::Open,
            (_, false) => PullState::Merged,
            _ => PullState::Closed,
        };
        Some(Pull { number, state })
    }

    async fn try_merge(&self, number: u64) -> bool {
        let (status, value) = self
            .call(
                Method::PUT,
                &format!("pulls/{number}/merge"),
                Some(json!({ "merge_method": "squash" })),
            )
            .await;
        match status {
            s if s.is_success() => true,
            StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::CONFLICT
            | StatusCode::UNPROCESSABLE_ENTITY => false,
            _ => panic!("merging #{number}: {status} {value}"),
        }
    }

    async fn milestone_open(&self, milestone: u64) -> bool {
        self.ok(Method::GET, &format!("milestones/{milestone}"), None)
            .await["state"]
            == "open"
    }

    async fn release(&self, tag: &str) -> Option<String> {
        self.created.record(Created::Release(tag.to_owned()));
        let (status, release) = self
            .call(Method::GET, &format!("releases/tags/{tag}"), None)
            .await;
        status
            .is_success()
            .then(|| release["html_url"].as_str().unwrap_or_default().to_owned())
    }

    async fn clean_up(&self) {
        for created in self.created.take().into_iter().rev() {
            match created {
                Created::Release(tag) => {
                    let (_, release) = self
                        .call(Method::GET, &format!("releases/tags/{tag}"), None)
                        .await;
                    if let Some(id) = release["id"].as_u64() {
                        self.call(Method::DELETE, &format!("releases/{id}"), None)
                            .await;
                    }
                    self.call(Method::DELETE, &format!("git/refs/tags/{tag}"), None)
                        .await;
                }
                Created::Pull { number, branch } => {
                    self.call(
                        Method::PATCH,
                        &format!("pulls/{number}"),
                        Some(json!({ "state": "closed" })),
                    )
                    .await;
                    self.call(Method::DELETE, &format!("git/refs/heads/{branch}"), None)
                        .await;
                }
                Created::Issue(number) => {
                    self.remove_labels(number).await;
                    // Deleting an issue takes the repository's admin: closing it is the most
                    // a writer can do.
                    self.call(
                        Method::PATCH,
                        &format!("issues/{number}"),
                        Some(json!({ "state": "closed", "state_reason": "not_planned" })),
                    )
                    .await;
                    self.call(
                        Method::DELETE,
                        &format!("git/refs/heads/fournil/{number}"),
                        None,
                    )
                    .await;
                }
                Created::Milestone(number) => {
                    self.call(Method::DELETE, &format!("milestones/{number}"), None)
                        .await;
                }
            }
        }
    }
}
