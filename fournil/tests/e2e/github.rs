//! The GitHub sandbox: fournil acts as the GitHub App, the person through their own token.

use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::config::ForgeConfig;
use domain::repo::ForgeId;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::sandbox::{
    Cleanup, Created, ForgeSection, IssueView, Ledger, Pull, PullState, Sandbox, setting,
    setting_or,
};

pub struct Github {
    http: reqwest::Client,
    token: String,
    repo: String,
    app_id: u64,
    private_key_file: PathBuf,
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
            repo: setting_or(
                "FOURNIL_SANDBOX_GITHUB_REPO",
                "therealm-tech/fournil-sandbox",
            ),
            app_id: setting("FOURNIL_SANDBOX_GITHUB_APP_ID")
                .parse()
                .expect("FOURNIL_SANDBOX_GITHUB_APP_ID is not a number"),
            private_key_file: setting("FOURNIL_SANDBOX_GITHUB_PRIVATE_KEY_FILE").into(),
            created: Ledger::default(),
        }
    }

    /// One call to the repository's REST API, retried on a server error.
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let url = format!("https://api.github.com/repos/{}", self.repo);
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

    pub fn private_key_file(&self) -> &Path {
        &self.private_key_file
    }

    fn owner(&self) -> &str {
        self.repo.split_once('/').map_or("", |(owner, _)| owner)
    }

    async fn close_open_issue(&self, issue: u64) {
        let (_, value) = self
            .call(Method::GET, &format!("issues/{issue}"), None)
            .await;
        if value["state"] == "open" {
            self.call(
                Method::PATCH,
                &format!("issues/{issue}"),
                Some(json!({ "state": "closed", "state_reason": "not_planned" })),
            )
            .await;
        }
    }

    async fn delete_branch(&self, branch: &str) {
        self.call(Method::DELETE, &format!("git/refs/heads/{branch}"), None)
            .await;
    }

    /// The check runs of the default branch's head that did not succeed.
    async fn red_checks(&self) -> Vec<String> {
        let repository = self.ok(Method::GET, "", None).await;
        let branch = repository["default_branch"].as_str().unwrap_or("main");
        let runs = self
            .ok(
                Method::GET,
                &format!("commits/{branch}/check-runs?per_page=100"),
                None,
            )
            .await;
        runs["check_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|run| {
                run["status"] != "completed"
                    || !matches!(
                        run["conclusion"].as_str(),
                        Some("success" | "neutral" | "skipped")
                    )
            })
            .map(|run| {
                format!(
                    "the check {} of {branch} is {} {}",
                    run["name"], run["status"], run["conclusion"]
                )
            })
            .collect()
    }
}

fn pull(value: &Value) -> Option<Pull> {
    let state = match (value["state"].as_str(), value["merged_at"].is_null()) {
        (Some("open"), _) => PullState::Open,
        (_, false) => PullState::Merged,
        _ => PullState::Closed,
    };
    Some(Pull {
        number: value["number"].as_u64()?,
        state,
        url: value["html_url"].as_str()?.to_owned(),
        body: value["body"].as_str().unwrap_or_default().to_owned(),
        merged_at: value["merged_at"].as_str().and_then(|t| t.parse().ok()),
    })
}

impl Sandbox for Github {
    fn forge(&self, _secrets: &Path) -> ForgeSection {
        ForgeSection {
            id: ForgeId("github".to_owned()),
            config: ForgeConfig::Github {
                url: "https://github.com".to_owned(),
                api_url: "https://api.github.com".to_owned(),
                app_id: self.app_id,
                private_key_file: self.private_key_file.clone(),
            },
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

    fn issue_url(&self, issue: u64) -> String {
        format!("https://github.com/{}/issues/{issue}", self.repo)
    }

    async fn close_issue_not_planned(&self, issue: u64) {
        self.ok(
            Method::PATCH,
            &format!("issues/{issue}"),
            Some(json!({ "state": "closed", "state_reason": "not_planned" })),
        )
        .await;
    }

    async fn close_milestone(&self, milestone: u64) {
        self.ok(
            Method::PATCH,
            &format!("milestones/{milestone}"),
            Some(json!({ "state": "closed" })),
        )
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
        let pull = pull(pulls.as_array()?.first()?)?;
        self.created.record(Created::Pull {
            number: pull.number,
            branch: branch.to_owned(),
        });
        Some(pull)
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

    async fn close_pull(&self, number: u64) {
        self.ok(
            Method::PATCH,
            &format!("pulls/{number}"),
            Some(json!({ "state": "closed" })),
        )
        .await;
    }

    async fn release(&self, tag: &str) -> Option<String> {
        let (status, release) = self
            .call(Method::GET, &format!("releases/tags/{tag}"), None)
            .await;
        if !status.is_success() {
            return None;
        }
        self.created.record(Created::Release(tag.to_owned()));
        Some(release["body"].as_str().unwrap_or_default().to_owned())
    }

    async fn busy(&self) -> Vec<String> {
        let issues = self
            .ok(Method::GET, "issues?state=open&per_page=100", None)
            .await;
        let pulls = self
            .ok(Method::GET, "pulls?state=open&per_page=100", None)
            .await;
        let milestones = self
            .ok(Method::GET, "milestones?state=open&per_page=100", None)
            .await;
        let issues = issues
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| i["pull_request"].is_null())
            .filter(|i| {
                i["labels"].as_array().into_iter().flatten().any(|l| {
                    l["name"]
                        .as_str()
                        .is_some_and(|n| n.starts_with("fournil::"))
                })
            })
            .map(|i| format!("the issue #{} {}", i["number"], i["title"]));
        let pulls = pulls
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| {
                p["head"]["ref"]
                    .as_str()
                    .is_some_and(|r| r.starts_with("fournil/"))
            })
            .map(|p| format!("the pull request #{} on {}", p["number"], p["head"]["ref"]));
        let milestones = milestones
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| format!("the milestone {}", m["title"]));
        issues
            .chain(pulls)
            .chain(milestones)
            .chain(self.red_checks().await)
            .map(|found| format!("{}: {found}", self.repo))
            .collect()
    }

    async fn clean_up(&self, keep: Cleanup) {
        for created in self.created.take().into_iter().rev() {
            match created {
                Created::Pull { number, branch } => {
                    self.call(
                        Method::PATCH,
                        &format!("pulls/{number}"),
                        Some(json!({ "state": "closed" })),
                    )
                    .await;
                    self.delete_branch(&branch).await;
                }
                Created::Issue(number) => {
                    self.remove_labels(number).await;
                    // Deleting an issue takes the repository's admin: closing it is the most
                    // a writer can do.
                    self.close_open_issue(number).await;
                    self.delete_branch(&format!("fournil/{number}")).await;
                }
                Created::Milestone(number) if keep == Cleanup::History => {
                    self.call(
                        Method::PATCH,
                        &format!("milestones/{number}"),
                        Some(json!({ "state": "closed" })),
                    )
                    .await;
                }
                Created::Milestone(number) => {
                    self.call(Method::DELETE, &format!("milestones/{number}"), None)
                        .await;
                }
                Created::Release(_) if keep == Cleanup::History => {}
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
            }
        }
    }
}
