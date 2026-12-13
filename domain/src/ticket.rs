use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A repository on the forge: `owner/name` on GitHub, `group/subgroup/project` on GitLab.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepoPath(pub String);

impl fmt::Display for RepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IssueNumber(pub u64);

impl fmt::Display for IssueNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A ticket is an issue of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TicketId {
    pub repo: RepoPath,
    pub issue: IssueNumber,
}

impl TicketId {
    /// The branch the publisher pushes the ticket's commits to.
    #[must_use]
    pub fn branch(&self) -> String {
        format!("fournil/{}", self.issue)
    }
}

impl fmt::Display for TicketId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.repo, self.issue)
    }
}

/// The state of a ticket, carried by a single `fournil::<state>` label on its issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TicketState {
    Ready,
    SpecCheck,
    WaitingUser,
    Blocked,
    Queued,
    Running,
    Publishing,
    Ci,
    Review,
    Merging,
    AwaitingMerge,
    NeedsHuman,
}

impl TicketState {
    pub const ALL: [Self; 12] = [
        Self::Ready,
        Self::SpecCheck,
        Self::WaitingUser,
        Self::Blocked,
        Self::Queued,
        Self::Running,
        Self::Publishing,
        Self::Ci,
        Self::Review,
        Self::Merging,
        Self::AwaitingMerge,
        Self::NeedsHuman,
    ];

    pub const LABEL_PREFIX: &'static str = "fournil::";

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::SpecCheck => "spec-check",
            Self::WaitingUser => "waiting-user",
            Self::Blocked => "blocked",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Publishing => "publishing",
            Self::Ci => "ci",
            Self::Review => "review",
            Self::Merging => "merging",
            Self::AwaitingMerge => "awaiting-merge",
            Self::NeedsHuman => "needs-human",
        }
    }

    /// The label on the issue, `fournil::<state>`.
    #[must_use]
    pub fn label(self) -> String {
        format!("{}{}", Self::LABEL_PREFIX, self.as_str())
    }

    /// The state a label stands for, or `None` for a label that is not fournil's.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        label.strip_prefix(Self::LABEL_PREFIX)?.parse().ok()
    }
}

impl fmt::Display for TicketState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown ticket state `{0}`")]
pub struct UnknownState(pub String);

impl FromStr for TicketState {
    type Err = UnknownState;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| UnknownState(s.to_owned()))
    }
}

/// What an account may do on a repository, mapped by each forge adapter from its own roles:
/// GitHub's triage and write, GitLab's reporter and developer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    None,
    Read,
    Triage,
    Write,
    Admin,
}

impl Access {
    /// Whether the account may set `fournil::ready` and answer questions as a maintainer.
    #[must_use]
    pub fn is_maintainer(self) -> bool {
        self >= Self::Triage
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Account {
    pub login: String,
    pub access: Access,
}

/// A milestone of a repository. Its title is the version it releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Milestone {
    pub id: u64,
    pub title: String,
    pub open: bool,
    pub open_issues: u32,
    pub closed_issues: u32,
}

/// An open issue carrying a `fournil::*` label, as the forge reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub ticket: TicketId,
    pub title: String,
    pub body: String,
    pub author: Account,
    /// The one `fournil::<state>` label; the adapter resolves several into one.
    pub state: TicketState,
    /// Who last applied `fournil::ready`, from the issue's timeline.
    pub ready_by: Option<Account>,
    /// When `fournil::ready` was last applied: runs before it belong to an earlier start.
    pub ready_at: Option<jiff::Timestamp>,
    pub milestone: Option<Milestone>,
    /// The `Depends-on:` line of the body, merged with the forge's own dependency links.
    pub depends_on: Vec<IssueNumber>,
}

/// Where a dependency stands. Only `Merged` satisfies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyStatus {
    Open,
    /// Closed by a merged pull request.
    Merged,
    /// Closed without a merge, but not as not planned.
    Closed,
    NotPlanned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: u64,
    pub author: Account,
    pub body: String,
    pub created_at: jiff::Timestamp,
}

const DEPENDS_ON: &str = "Depends-on:";

/// The issues listed on the `Depends-on:` lines of an issue body, as `#12, #13`.
#[must_use]
pub fn parse_depends_on(body: &str) -> Vec<IssueNumber> {
    let mut issues: Vec<IssueNumber> = body
        .lines()
        .filter_map(|line| line.trim().strip_prefix(DEPENDS_ON))
        .flat_map(|list| list.split([',', ' ']))
        .filter_map(|item| item.trim().strip_prefix('#')?.parse().ok())
        .map(IssueNumber)
        .collect();
    issues.sort_unstable();
    issues.dedup();
    issues
}

/// A ticket as the user's agent drafts it through `fournil mcp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketDraft {
    pub repo: RepoPath,
    pub title: String,
    pub description: String,
    pub acceptance_criteria: Vec<String>,
    /// The milestone's title, its version.
    pub milestone: String,
    pub depends_on: Vec<IssueNumber>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DraftError {
    #[error("the ticket has no title")]
    NoTitle,
    #[error("the ticket has no acceptance criteria")]
    NoAcceptanceCriteria,
    #[error("the ticket has no milestone")]
    NoMilestone,
}

impl TicketDraft {
    /// Checks the ticket format the MCP server enforces.
    ///
    /// # Errors
    ///
    /// An empty title, no non-blank acceptance criterion, or an empty milestone.
    pub fn validate(&self) -> Result<(), DraftError> {
        if self.title.trim().is_empty() {
            return Err(DraftError::NoTitle);
        }
        if self.acceptance_criteria.iter().all(|c| c.trim().is_empty()) {
            return Err(DraftError::NoAcceptanceCriteria);
        }
        if self.milestone.trim().is_empty() {
            return Err(DraftError::NoMilestone);
        }
        Ok(())
    }

    /// The issue body: the description, the acceptance criteria as a checklist, then the
    /// `Depends-on:` line that [`parse_depends_on`] reads back.
    #[must_use]
    pub fn body(&self) -> String {
        let mut body = format!("{}\n\n## Acceptance criteria\n\n", self.description.trim());
        for criterion in self
            .acceptance_criteria
            .iter()
            .filter(|c| !c.trim().is_empty())
        {
            body.push_str("- [ ] ");
            body.push_str(criterion.trim());
            body.push('\n');
        }
        if !self.depends_on.is_empty() {
            let list: Vec<String> = self.depends_on.iter().map(|i| format!("#{i}")).collect();
            body.push('\n');
            body.push_str(DEPENDS_ON);
            body.push(' ');
            body.push_str(&list.join(", "));
            body.push('\n');
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> TicketDraft {
        TicketDraft {
            repo: RepoPath("acme/shop".into()),
            title: "Add a cart".into(),
            description: "Users keep items for later.".into(),
            acceptance_criteria: vec!["an item added stays in the cart".into()],
            milestone: "1.2.0".into(),
            depends_on: vec![IssueNumber(12), IssueNumber(7)],
        }
    }

    #[test]
    fn every_state_round_trips_through_its_label() {
        let states = TicketState::ALL;

        let parsed: Vec<_> = states
            .iter()
            .map(|s| TicketState::from_label(&s.label()))
            .collect();

        assert_eq!(parsed, states.map(Some).to_vec());
    }

    #[test]
    fn a_label_is_scoped_under_fournil() {
        let state = TicketState::AwaitingMerge;

        let label = state.label();

        assert_eq!(label, "fournil::awaiting-merge");
    }

    #[test]
    fn a_foreign_or_unknown_label_is_no_state() {
        let labels = ["bug", "fournil::done", "fournil:ready", "ready"];

        let parsed: Vec<_> = labels.iter().map(|l| TicketState::from_label(l)).collect();

        assert_eq!(parsed, [None, None, None, None]);
    }

    #[test]
    fn a_state_serializes_as_its_label_suffix() {
        let state = TicketState::NeedsHuman;

        let json = serde_json::to_string(&state).unwrap();

        assert_eq!(json, "\"needs-human\"");
    }

    #[test]
    fn triage_access_or_more_makes_a_maintainer() {
        let levels = [
            Access::None,
            Access::Read,
            Access::Triage,
            Access::Write,
            Access::Admin,
        ];

        let maintainers: Vec<_> = levels.iter().map(|a| a.is_maintainer()).collect();

        assert_eq!(maintainers, [false, false, true, true, true]);
    }

    #[test]
    fn a_tickets_branch_is_fournil_slash_issue() {
        let ticket = TicketId {
            repo: RepoPath("acme/shop".into()),
            issue: IssueNumber(42),
        };

        let branch = ticket.branch();

        assert_eq!(branch, "fournil/42");
    }

    #[test]
    fn lists_each_dependency_once_in_order() {
        let body = "Some text #99\n\nDepends-on: #12, #7\n  Depends-on: #12 #3\nnot Depends-on: #5";

        let issues = parse_depends_on(body);

        assert_eq!(issues, [IssueNumber(3), IssueNumber(7), IssueNumber(12)]);
    }

    #[test]
    fn ignores_issue_mentions_outside_depends_on() {
        let body = "Fixes #4 and mentions #5.";

        let issues = parse_depends_on(body);

        assert_eq!(issues, []);
    }

    #[test]
    fn accepts_a_complete_draft() {
        let draft = draft();

        let result = draft.validate();

        assert_eq!(result, Ok(()));
    }

    #[test]
    fn names_the_part_a_draft_misses() {
        let untitled = TicketDraft {
            title: " ".into(),
            ..draft()
        };
        let uncriteried = TicketDraft {
            acceptance_criteria: vec![String::new()],
            ..draft()
        };
        let unplanned = TicketDraft {
            milestone: String::new(),
            ..draft()
        };

        let results = [
            untitled.validate(),
            uncriteried.validate(),
            unplanned.validate(),
        ];

        assert_eq!(
            results,
            [
                Err(DraftError::NoTitle),
                Err(DraftError::NoAcceptanceCriteria),
                Err(DraftError::NoMilestone),
            ]
        );
    }

    #[test]
    fn a_rendered_draft_lists_its_criteria_and_dependencies() {
        let draft = draft();

        let body = draft.body();

        assert!(body.contains("- [ ] an item added stays in the cart\n"));
        assert_eq!(parse_depends_on(&body), [IssueNumber(7), IssueNumber(12)]);
    }
}
