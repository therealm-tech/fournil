//! The gates an approved pull request passes before fournil enables the forge's auto-merge.

use std::fmt;

use domain::config::RepositoryConfig;
use domain::ports::forge::{CiStatus, PullRequest};

use crate::ports::Changes;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    AutoMergeOff,
    /// Without a required check, the forge would merge before any CI ran.
    NoRequiredCheck,
    CiNotGreen,
    SensitivePath(String),
    DiffTooLarge {
        lines: u32,
        max: u32,
    },
    BudgetSpent,
    ChangesRequested,
}

impl fmt::Display for Gate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AutoMergeOff => f.write_str("auto-merge is off for the repository"),
            Self::NoRequiredCheck => f.write_str("the default branch requires no CI check"),
            Self::CiNotGreen => f.write_str("CI is not green"),
            Self::SensitivePath(path) => write!(f, "{path} is a sensitive path"),
            Self::DiffTooLarge { lines, max } => {
                write!(f, "{lines} changed lines, above the limit of {max}")
            }
            Self::BudgetSpent => f.write_str("the ticket's budget is spent"),
            Self::ChangesRequested => f.write_str("a person requested changes"),
        }
    }
}

pub struct Inputs<'a> {
    pub repository: &'a RepositoryConfig,
    pub required_check: bool,
    pub pull_request: &'a PullRequest,
    pub changes: &'a Changes,
    pub budget_spent: bool,
}

/// The gates that do not pass; auto-merge is on only when there is none.
#[must_use]
pub fn failing(inputs: &Inputs<'_>) -> Vec<Gate> {
    let mut failing = Vec::new();
    if !inputs.repository.auto_merge {
        failing.push(Gate::AutoMergeOff);
    }
    if !inputs.required_check {
        failing.push(Gate::NoRequiredCheck);
    }
    if inputs.pull_request.ci != CiStatus::Green {
        failing.push(Gate::CiNotGreen);
    }
    failing.extend(
        sensitive_files(inputs.repository, &inputs.changes.files)
            .map(|f| Gate::SensitivePath(f.to_owned())),
    );
    if inputs.changes.lines > inputs.repository.max_diff_lines {
        failing.push(Gate::DiffTooLarge {
            lines: inputs.changes.lines,
            max: inputs.repository.max_diff_lines,
        });
    }
    if inputs.budget_spent {
        failing.push(Gate::BudgetSpent);
    }
    if !inputs.pull_request.change_requests.is_empty() {
        failing.push(Gate::ChangesRequested);
    }
    failing
}

/// The changed `files` under one of the repository's sensitive paths.
pub fn sensitive_files<'a>(
    repository: &'a RepositoryConfig,
    files: &'a [String],
) -> impl Iterator<Item = &'a str> {
    files.iter().map(String::as_str).filter(|file| {
        repository
            .sensitive_paths()
            .any(|glob| glob_matches(glob, file))
    })
}

/// `**` stands for any number of directories, none included, and `*` for any part of a name.
fn glob_matches(glob: &str, path: &str) -> bool {
    let glob: Vec<_> = glob.split('/').collect();
    let path: Vec<_> = path.split('/').collect();
    segments_match(&glob, &path)
}

fn segments_match(glob: &[&str], path: &[&str]) -> bool {
    match (glob.split_first(), path.split_first()) {
        (None, None) => true,
        (Some((&"**", [])), _) => !path.is_empty(),
        (Some((&"**", rest)), _) => {
            segments_match(rest, path) || (!path.is_empty() && segments_match(glob, &path[1..]))
        }
        (Some((pattern, glob_rest)), Some((name, path_rest))) => {
            name_matches(pattern.as_bytes(), name.as_bytes())
                && segments_match(glob_rest, path_rest)
        }
        _ => false,
    }
}

fn name_matches(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|skip| name_matches(rest, &name[skip..])),
        Some((c, rest)) => name.first() == Some(c) && name_matches(rest, &name[1..]),
    }
}

#[cfg(test)]
mod tests {
    use domain::ports::forge::{ChangeRequest, PullRequestId, PullRequestState};
    use domain::repo::RepoRef;
    use domain::run::CommitId;
    use domain::ticket::{Access, Account};

    use super::*;

    fn repository() -> RepositoryConfig {
        serde_json::from_value(serde_json::json!({
            "forge": "github",
            "path": "acme/shop",
            "auto_merge": true,
            "max_diff_lines": 100,
            "sensitive_paths": ["infra/**"],
        }))
        .unwrap()
    }

    fn pull_request() -> PullRequest {
        PullRequest {
            id: PullRequestId {
                repo: RepoRef::new("github", "acme/shop"),
                number: 7,
            },
            url: "https://github.com/acme/shop/pull/7".into(),
            head: CommitId("abc".into()),
            state: PullRequestState::Open,
            ci: CiStatus::Green,
            change_requests: vec![],
            auto_merge: false,
        }
    }

    fn changes(files: &[&str], lines: u32) -> Changes {
        Changes {
            files: files.iter().map(|&f| f.to_owned()).collect(),
            lines,
        }
    }

    #[test]
    fn lets_a_small_green_change_off_the_sensitive_paths_merge() {
        let repository = repository();
        let pull_request = pull_request();
        let changes = changes(&["src/cart.rs"], 40);

        let failing = failing(&Inputs {
            repository: &repository,
            required_check: true,
            pull_request: &pull_request,
            changes: &changes,
            budget_spent: false,
        });

        assert_eq!(failing, []);
    }

    #[test]
    fn names_every_gate_that_does_not_pass() {
        let mut repository = repository();
        repository.auto_merge = false;
        let pull_request = PullRequest {
            ci: CiStatus::None,
            change_requests: vec![ChangeRequest {
                author: Account {
                    login: "ada".into(),
                    access: Access::Write,
                },
                comments: vec![],
                submitted_at: jiff::Timestamp::UNIX_EPOCH,
            }],
            ..pull_request()
        };
        let changes = changes(&["infra/dns.tf", "src/cart.rs"], 400);

        let failing = failing(&Inputs {
            repository: &repository,
            required_check: false,
            pull_request: &pull_request,
            changes: &changes,
            budget_spent: true,
        });

        assert_eq!(
            failing,
            [
                Gate::AutoMergeOff,
                Gate::NoRequiredCheck,
                Gate::CiNotGreen,
                Gate::SensitivePath("infra/dns.tf".into()),
                Gate::DiffTooLarge {
                    lines: 400,
                    max: 100
                },
                Gate::BudgetSpent,
                Gate::ChangesRequested,
            ]
        );
    }

    #[test]
    fn finds_the_changed_files_on_a_default_or_configured_sensitive_path() {
        let repository = repository();
        let files: Vec<String> = [
            ".github/workflows/ci.yaml",
            "docs/CLAUDE.md",
            "crates/core/Cargo.toml",
            "requirements-dev.txt",
            "infra/dns/main.tf",
            "mise.toml",
            "src/main.rs",
            "infra",
            "docs/mise.toml",
        ]
        .map(String::from)
        .to_vec();

        let sensitive: Vec<_> = sensitive_files(&repository, &files).collect();

        assert_eq!(sensitive, &files[..6]);
    }
}
