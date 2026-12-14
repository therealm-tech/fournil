//! The parts of GitHub's REST payloads the adapter reads.

use jiff::Timestamp;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct User {
    pub(crate) login: String,
    #[serde(rename = "type", default)]
    pub(crate) kind: String,
}

impl User {
    pub(crate) fn is_bot(&self) -> bool {
        self.kind == "Bot"
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Label {
    pub(crate) name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Milestone {
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) open_issues: u32,
    #[serde(default)]
    pub(crate) closed_issues: u32,
}

impl From<Milestone> for domain::ticket::Milestone {
    fn from(m: Milestone) -> Self {
        Self {
            id: m.number,
            title: m.title,
            open: m.state == "open",
            open_issues: m.open_issues,
            closed_issues: m.closed_issues,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Issue {
    pub(crate) number: u64,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) body: Option<String>,
    pub(crate) user: User,
    #[serde(default)]
    pub(crate) labels: Vec<Label>,
    #[serde(default)]
    pub(crate) milestone: Option<Milestone>,
    /// Set on the pull requests the issues endpoints also return.
    #[serde(default)]
    pub(crate) pull_request: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TimelineEvent {
    #[serde(default)]
    pub(crate) event: String,
    #[serde(default)]
    pub(crate) actor: Option<User>,
    #[serde(default)]
    pub(crate) created_at: Option<Timestamp>,
    #[serde(default)]
    pub(crate) label: Option<Label>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Comment {
    pub(crate) id: u64,
    pub(crate) user: User,
    #[serde(default)]
    pub(crate) body: Option<String>,
    pub(crate) created_at: Timestamp,
}

/// An account as `/user` and `/user/{id}` answer it.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Person {
    pub(crate) id: u64,
    pub(crate) login: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Permission {
    #[serde(default)]
    pub(crate) permission: String,
    #[serde(default)]
    pub(crate) role_name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Ref {
    #[serde(rename = "ref")]
    pub(crate) name: String,
    pub(crate) sha: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PullRequest {
    pub(crate) number: u64,
    pub(crate) node_id: String,
    pub(crate) html_url: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) merged_at: Option<Timestamp>,
    /// Once merged, the commit the pull request landed as: merge, squash or last rebased.
    #[serde(default)]
    pub(crate) merge_commit_sha: Option<String>,
    pub(crate) head: Ref,
    pub(crate) base: Ref,
    #[serde(default)]
    pub(crate) auto_merge: Option<serde_json::Value>,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) body: Option<String>,
    #[serde(default)]
    pub(crate) labels: Vec<Label>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Review {
    pub(crate) id: u64,
    #[serde(default)]
    pub(crate) user: Option<User>,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) body: Option<String>,
    #[serde(default)]
    pub(crate) submitted_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ReviewComment {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) line: Option<u32>,
    #[serde(default)]
    pub(crate) body: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct CheckOutput {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) summary: Option<String>,
    #[serde(default)]
    pub(crate) text: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CheckApp {
    #[serde(default)]
    pub(crate) slug: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CheckRun {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) conclusion: Option<String>,
    #[serde(default)]
    pub(crate) started_at: Option<Timestamp>,
    #[serde(default)]
    pub(crate) app: Option<CheckApp>,
    #[serde(default)]
    pub(crate) output: CheckOutput,
}

impl CheckRun {
    pub(crate) fn is_actions(&self) -> bool {
        self.app
            .as_ref()
            .is_some_and(|a| a.slug == "github-actions")
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CommitStatus {
    pub(crate) context: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) target_url: Option<String>,
    pub(crate) created_at: Timestamp,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct WorkflowRun {
    pub(crate) id: u64,
    #[serde(default)]
    pub(crate) conclusion: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Repository {
    pub(crate) full_name: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
    pub(crate) default_branch: String,
    #[serde(default)]
    pub(crate) allow_squash_merge: Option<bool>,
    #[serde(default)]
    pub(crate) allow_rebase_merge: Option<bool>,
    /// Absent counts as private: only an explicit `false` opens a repository to everyone.
    #[serde(default)]
    pub(crate) private: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Commit {
    pub(crate) sha: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Branch {
    pub(crate) commit: Commit,
    #[serde(default)]
    pub(crate) protection: Option<BranchProtection>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct BranchProtection {
    #[serde(default)]
    pub(crate) required_status_checks: Option<RequiredStatusChecks>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct RequiredStatusChecks {
    #[serde(default)]
    pub(crate) contexts: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BranchRule {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) parameters: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct GitObject {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) sha: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct GitRef {
    pub(crate) object: GitObject,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Release {
    pub(crate) html_url: String,
    #[serde(default)]
    pub(crate) body: Option<String>,
    #[serde(default)]
    pub(crate) published_at: Option<Timestamp>,
}
