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
}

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
    #[serde(default)]
    pub only_allow_merge_if_pipeline_succeeds: bool,
    #[serde(default)]
    pub merge_trains_enabled: Option<bool>,
    #[serde(default)]
    pub ci_config_path: Option<String>,
}

/// A project of a list, which holds no more of it than its path.
#[derive(Debug, Clone, Deserialize)]
pub struct ListedProject {
    pub path_with_namespace: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Branch {
    pub commit: Commit,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Commit {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Issue {
    pub iid: u64,
    pub title: String,
    pub description: Option<String>,
    pub state: String,
    pub labels: Vec<String>,
    pub author: User,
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
    pub state: String,
    pub web_url: String,
    pub sha: Option<String>,
    pub updated_at: jiff::Timestamp,
    #[serde(default)]
    pub merge_when_pipeline_succeeds: bool,
    /// Only in the answer for one merge request, not in lists.
    pub head_pipeline: Option<Pipeline>,
}

/// The outcome of cancelling an auto-merge.
#[derive(Debug, Clone, Deserialize)]
pub struct Cancellation {
    pub status: String,
    pub message: Option<String>,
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
    pub status: String,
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
