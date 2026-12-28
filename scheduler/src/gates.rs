//! The gates an approved pull request passes before fournil enables the forge's auto-merge.

use std::fmt;

use domain::command::Changes;
use domain::config::RepositoryConfig;
use domain::ports::forge::{CiStatus, PullRequest};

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
    // Turning auto-merge on may itself start a check. Once it is on, the forge waits for the
    // required check, whoever turned it on.
    let started_since = inputs.pull_request.auto_merge
        && matches!(inputs.pull_request.ci, CiStatus::Pending { .. });
    if inputs.pull_request.ci != CiStatus::Green && !started_since {
        failing.push(Gate::CiNotGreen);
    }
    failing.extend(
        inputs
            .repository
            .sensitive_files(&inputs.changes.files)
            .into_iter()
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
            head: CommitId("abc".into()),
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
}
