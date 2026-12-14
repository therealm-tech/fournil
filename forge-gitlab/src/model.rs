//! The parts of GitLab's REST API responses the adapter reads.

use domain::ticket::Access;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub id: u64,
    pub username: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Member {
    pub access_level: u32,
    /// The user's account: `active`, `blocked`, `deactivated`, `banned`…
    #[serde(default)]
    pub state: Option<String>,
    /// The membership: `active`, or `awaiting` an approval. Premium and Ultimate only: absent
    /// elsewhere, where every member listed is active.
    #[serde(default)]
    pub membership_state: Option<String>,
}

impl Member {
    pub fn is_active(&self) -> bool {
        let active = |state: &Option<String>| state.as_deref().is_none_or(|s| s == "active");
        active(&self.state) && active(&self.membership_state)
    }
}

/// Who sees a project, and its parts the UI shows. An absent field counts as restricted.
#[derive(Debug, Clone, Deserialize)]
pub struct ProjectVisibility {
    pub visibility: Option<String>,
    pub issues_access_level: Option<String>,
    pub repository_access_level: Option<String>,
    pub merge_requests_access_level: Option<String>,
}

impl ProjectVisibility {
    /// Whether anyone, logged in or not, sees its issues, code and merge requests.
    #[must_use]
    pub fn is_public(&self) -> bool {
        let enabled = |level: &Option<String>| level.as_deref() == Some("enabled");
        self.visibility.as_deref() == Some("public")
            && enabled(&self.issues_access_level)
            && enabled(&self.repository_access_level)
            && enabled(&self.merge_requests_access_level)
    }
}

/// The lowest role that reads a private project's code and merge requests: a guest reads
/// neither.
pub const REPORTER: u32 = 20;

/// GitLab's roles mapped onto fournil's access levels: a reporter can label issues like a
/// GitHub triager, a developer pushes like a writer. A planner is not trusted: the role exists
/// to plan work, and fournil reads its labels as an order to write code.
#[must_use]
pub fn access(level: u32) -> Access {
    match level {
        0..10 => Access::None,
        10..20 => Access::Read,
        20..30 => Access::Triage,
        30..40 => Access::Write,
        _ => Access::Admin,
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Project {
    pub id: u64,
    pub path_with_namespace: String,
    pub description: Option<String>,
    pub default_branch: Option<String>,
    pub http_url_to_repo: String,
    #[serde(default)]
    pub only_allow_merge_if_pipeline_succeeds: bool,
    #[serde(default)]
    pub merge_trains_enabled: Option<bool>,
    #[serde(default)]
    pub ci_config_path: Option<String>,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Branch {
    pub commit: Commit,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Commit {
    pub id: String,
    pub committed_date: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MilestoneRef {
    pub id: u64,
    pub title: String,
    pub state: String,
    /// Set on a project milestone, absent on a group milestone.
    pub project_id: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IssueStatistics {
    pub statistics: StatisticsBody,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StatisticsBody {
    pub counts: Counts,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Counts {
    pub opened: u32,
    pub closed: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Issue {
    pub iid: u64,
    pub title: String,
    pub description: Option<String>,
    pub state: String,
    pub labels: Vec<String>,
    pub author: User,
    pub milestone: Option<MilestoneRef>,
    pub moved_to_id: Option<u64>,
    pub duplicated_to_id: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LabelEvent {
    pub user: Option<User>,
    pub created_at: jiff::Timestamp,
    /// `None` once the label has been deleted.
    pub label: Option<LabelName>,
    pub action: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LabelName {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LinkedIssue {
    pub iid: u64,
    pub link_type: String,
    pub references: References,
}

#[derive(Debug, Clone, Deserialize)]
pub struct References {
    /// `group/project#12`.
    pub full: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Note {
    pub id: u64,
    pub body: String,
    pub author: User,
    pub created_at: jiff::Timestamp,
    pub system: bool,
    #[serde(default)]
    pub resolvable: bool,
    #[serde(default)]
    pub resolved: bool,
    pub position: Option<Position>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Position {
    pub new_path: Option<String>,
    pub old_path: Option<String>,
    pub new_line: Option<u32>,
    pub old_line: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Discussion {
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MergeRequest {
    pub iid: u64,
    pub source_project_id: Option<u64>,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    pub state: String,
    pub web_url: String,
    pub sha: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    pub updated_at: jiff::Timestamp,
    pub merged_at: Option<jiff::Timestamp>,
    pub merge_commit_sha: Option<String>,
    pub squash_commit_sha: Option<String>,
    #[serde(default)]
    pub merge_when_pipeline_succeeds: bool,
    /// Only in the answer for one merge request, not in lists.
    pub head_pipeline: Option<Pipeline>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Reviewer {
    pub user: User,
    pub state: String,
    pub created_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Pipeline {
    pub id: u64,
    pub project_id: Option<u64>,
    pub sha: String,
    #[serde(default, rename = "ref")]
    pub git_ref: Option<String>,
    pub status: String,
    #[serde(default)]
    pub source: Option<String>,
    pub created_at: jiff::Timestamp,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub allow_failure: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Bridge {
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub allow_failure: bool,
    pub downstream_pipeline: Option<Pipeline>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Tag {
    pub commit: Commit,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Compare {
    pub commits: Vec<Commit>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    #[serde(rename = "_links")]
    pub links: ReleaseLinks,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub released_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseLinks {
    #[serde(rename = "self")]
    pub web: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusts_reporters_and_above_as_maintainers() {
        let levels = [
            (0, false),
            (5, false),
            (10, false),
            (15, false),
            (20, true),
            (30, true),
            (40, true),
            (50, true),
        ];

        for (level, maintainer) in levels {
            let access = access(level);

            assert_eq!(access.is_maintainer(), maintainer, "level {level}");
        }
    }
}
