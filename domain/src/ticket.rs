use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::repo::{DEPENDS_ON, ForgeKind, RepoRef, depends_on_line};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IssueNumber(pub u64);

impl fmt::Display for IssueNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A ticket is an issue of one repository, and its change one pull request there.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TicketId {
    pub repo: RepoRef,
    pub issue: IssueNumber,
}

impl TicketId {
    /// The branch the publisher pushes the ticket's commits to.
    #[must_use]
    pub fn branch(&self) -> String {
        format!("fournil/{}", self.issue)
    }

    /// The web page of its issue.
    #[must_use]
    pub fn web_url(&self) -> String {
        let issues = match self.repo.forge.kind() {
            ForgeKind::Github => "issues",
            ForgeKind::Gitlab => "-/issues",
        };
        format!("{}/{issues}/{}", self.repo.web_url(), self.issue)
    }
}

impl fmt::Display for TicketId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.repo, self.issue)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is no ticket: `<forge>:<path>#<issue>`")]
pub struct InvalidTicketId(pub String);

impl FromStr for TicketId {
    type Err = InvalidTicketId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (repo, issue) = s.rsplit_once('#')?;
            Some(Self {
                repo: repo.parse().ok()?,
                issue: IssueNumber(issue.parse().ok()?),
            })
        };
        parse().ok_or_else(|| InvalidTicketId(s.to_owned()))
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
    /// Whether the account may direct an agent: set `fournil::ready`, answer its questions,
    /// request changes of it.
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

/// The prefix of the labels that pick a profile of the ticket's workspace:
/// `fournil::profile::<name>`.
pub const PROFILE_LABEL_PREFIX: &str = "fournil::profile::";

/// The profile a label names, or `None` for a label that names none.
#[must_use]
pub fn profile_of_label(label: &str) -> Option<&str> {
    label
        .strip_prefix(PROFILE_LABEL_PREFIX)
        .filter(|name| !name.is_empty())
}

/// A `fournil::profile::<name>` label on an issue, and who last applied it, from the issue's
/// timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLabel {
    pub name: String,
    pub applied_by: Option<Account>,
}

impl ProfileLabel {
    /// Whether the label picks the ticket's profile: only a maintainer's does, as anyone may
    /// apply a label through an issue template.
    #[must_use]
    pub fn counts(&self) -> bool {
        self.applied_by
            .as_ref()
            .is_some_and(|account| account.access.is_maintainer())
    }
}

/// A change of an issue's title or body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    /// `None` when the forge no longer knows the account.
    pub by: Option<Account>,
    pub at: jiff::Timestamp,
}

impl Edit {
    /// The first of `edits` from `ready_at` on that no maintainer made. One of the same second
    /// counts: the forges date to the second, and which came first is unknown.
    #[must_use]
    pub fn first_untrusted(
        edits: impl IntoIterator<Item = Self>,
        ready_at: jiff::Timestamp,
    ) -> Option<Self> {
        edits
            .into_iter()
            .filter(|edit| edit.at >= ready_at)
            .filter(|edit| !edit.by.as_ref().is_some_and(|a| a.access.is_maintainer()))
            .min_by_key(|edit| edit.at)
    }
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
    /// The first change made to the title or the body since `ready_at` by someone below
    /// maintainer: what a maintainer read when setting `ready` is no longer what an agent reads.
    #[serde(default)]
    pub edited: Option<Edit>,
    /// When the label of `state` was last applied; `None` when the forge does not show it.
    #[serde(default)]
    pub state_since: Option<jiff::Timestamp>,
    /// The `Depends-on:` entries of the body, merged with the forge's own dependency links.
    pub depends_on: Vec<TicketId>,
    /// The `Depends-on:` entries that name no issue, as written.
    pub unresolved_depends_on: Vec<String>,
    /// The `fournil::profile::<name>` labels the issue carries.
    #[serde(default)]
    pub profile_labels: Vec<ProfileLabel>,
    /// Every label the issue carries, whoever applied it.
    #[serde(default)]
    pub labels: Vec<String>,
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

/// What starts the hidden marker each of fournil's own comments ends with.
pub const COMMENT_MARKER: &str = "<!-- fournil:";

impl Comment {
    /// The last of fournil's markers in the comment. Anyone can copy one: it says nothing of
    /// who wrote the comment.
    #[must_use]
    pub fn marker(&self) -> Option<&str> {
        let marker = &self.body[self.body.rfind(COMMENT_MARKER)?..];
        let end = marker.find("-->")? + "-->".len();
        Some(&marker[..end])
    }
}

impl Issue {
    /// Whom to ask about the ticket: who set it `ready`, as the author's answers may not count.
    #[must_use]
    pub fn contact(&self) -> &Account {
        self.ready_by.as_ref().unwrap_or(&self.author)
    }
}

/// A ticket to open on its forge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketDraft {
    pub repo: RepoRef,
    pub title: String,
    pub description: String,
    pub acceptance_criteria: Vec<String>,
    pub depends_on: Vec<TicketId>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DraftError {
    #[error("the ticket has no title")]
    NoTitle,
    #[error("the ticket has no acceptance criteria")]
    NoAcceptanceCriteria,
    #[error(
        "the title is over {MAX_TITLE} characters, on several lines or holds a control character"
    )]
    Title,
    #[error("the ticket is over {MAX_BODY} characters")]
    TooLong,
    #[error("the ticket holds a control character")]
    ControlCharacter,
    #[error("the ticket has over {MAX_DEPENDENCIES} dependencies")]
    TooManyDependencies,
    /// It would set a dependency nobody checked.
    #[error("a line starts with `Depends-on:`: give the dependencies apart from the text")]
    DependencyInText,
    /// GitLab would run it with the rights of the workspace's connection, `/label` included.
    #[error("the line `{0}` is a GitLab quick action: put it in backticks or reword it")]
    QuickAction(String),
}

/// The most characters GitLab takes in a title, one under GitHub's.
pub const MAX_TITLE: usize = 255;

/// The most tickets one waits for: each is a call to a forge.
pub const MAX_DEPENDENCIES: usize = 20;

/// Under the 65 536 characters GitHub takes in a body.
pub const MAX_BODY: usize = 60_000;

/// The lines of `text`, trimmed, for whatever a forge may take as the end of one.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .map(str::trim)
}

/// Whether GitLab may read `line` as a quick action: a slash, one word, then a space or nothing.
fn is_quick_action(line: &str) -> bool {
    line.strip_prefix('/').is_some_and(|rest| {
        let word = rest.split(char::is_whitespace).next().unwrap_or_default();
        !word.is_empty() && word.chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

impl TicketDraft {
    /// Checks the ticket format.
    ///
    /// # Errors
    ///
    /// An empty title, no non-blank acceptance criterion, a text over what the forges take, or
    /// one that would do more there than describe the ticket.
    pub fn validate(&self) -> Result<(), DraftError> {
        if self.title.trim().is_empty() {
            return Err(DraftError::NoTitle);
        }
        if self.acceptance_criteria.iter().all(|c| c.trim().is_empty()) {
            return Err(DraftError::NoAcceptanceCriteria);
        }
        // GitLab deletes each `\r` before it looks for quick actions: `/\rlabel` is one there.
        let forbidden = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
        if self.title.chars().count() > MAX_TITLE
            || lines(&self.title).nth(1).is_some()
            || self.title.contains(forbidden)
        {
            return Err(DraftError::Title);
        }
        let text = self.text();
        if text.contains(forbidden) {
            return Err(DraftError::ControlCharacter);
        }
        for line in lines(&text) {
            if line.starts_with(DEPENDS_ON) {
                return Err(DraftError::DependencyInText);
            }
            if self.repo.forge.kind() == ForgeKind::Gitlab && is_quick_action(line) {
                return Err(DraftError::QuickAction(line.chars().take(80).collect()));
            }
        }
        if self.depends_on.len() > MAX_DEPENDENCIES {
            return Err(DraftError::TooManyDependencies);
        }
        if self.body().chars().count() > MAX_BODY {
            return Err(DraftError::TooLong);
        }
        Ok(())
    }

    /// The issue body: where it comes from, as the forge shows the account of the workspace's
    /// connection alone, the `Depends-on:` line that [`crate::repo::parse_depends_on`] reads
    /// back, then what was written, whose unclosed HTML comment would hide what follows it.
    #[must_use]
    pub fn body(&self) -> String {
        let mut body = "_Opened through Fournil, for a member of its workspace._\n".to_owned();
        if let Some(line) = depends_on_line(&self.depends_on, &self.repo) {
            body.push('\n');
            body.push_str(&line);
            body.push('\n');
        }
        body.push('\n');
        body.push_str(&self.text());
        body
    }

    /// The description, then the acceptance criteria as a checklist.
    fn text(&self) -> String {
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
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::parse_depends_on;

    fn ticket(forge: &str, path: &str, issue: u64) -> TicketId {
        TicketId {
            repo: RepoRef::new(forge, path),
            issue: IssueNumber(issue),
        }
    }

    fn draft() -> TicketDraft {
        TicketDraft {
            repo: RepoRef::new("github.com", "acme/shop"),
            title: "Add a cart".into(),
            description: "Users keep items for later.".into(),
            acceptance_criteria: vec!["an item added stays in the cart".into()],
            depends_on: vec![
                ticket("github.com", "acme/shop", 12),
                ticket("gitlab.corp.example", "platform/auth", 3),
            ],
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
    fn a_profile_label_names_its_profile() {
        let labels = [
            "fournil::profile::fast",
            "fournil::profile::",
            "fournil::ready",
        ];

        let names = labels.map(profile_of_label);

        assert_eq!(names, [Some("fast"), None, None]);
    }

    #[test]
    fn a_profile_label_is_no_state() {
        let state = TicketState::from_label("fournil::profile::fast");

        assert_eq!(state, None);
    }

    #[test]
    fn a_tickets_branch_is_fournil_slash_issue() {
        let ticket = ticket("github.com", "acme/shop", 42);

        let branch = ticket.branch();

        assert_eq!(branch, "fournil/42");
    }

    #[test]
    fn a_ticket_displays_its_forge_repository_and_issue() {
        let ticket = ticket("gitlab.corp.example", "platform/auth", 3);

        let shown = ticket.to_string();

        assert_eq!(shown, "gitlab.corp.example:platform/auth#3");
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

        let results = [untitled.validate(), uncriteried.validate()];

        assert_eq!(
            results,
            [
                Err(DraftError::NoTitle),
                Err(DraftError::NoAcceptanceCriteria),
            ]
        );
    }

    #[test]
    fn refuses_a_dependency_written_in_the_text() {
        let texts = [
            "Depends-on: acme/secret#1",
            "Why.\n  Depends-on: #3",
            "Why.\u{2028}Depends-on: #3",
        ];

        for text in texts {
            let described = TicketDraft {
                description: text.into(),
                ..draft()
            };
            let criterion = TicketDraft {
                acceptance_criteria: vec![format!("it works\n{text}")],
                ..draft()
            };

            let results = [described.validate(), criterion.validate()];

            let refused = Err(DraftError::DependencyInText);
            assert_eq!(results, [refused.clone(), refused], "{text:?}");
        }
    }

    #[test]
    fn refuses_a_gitlab_quick_action_wherever_a_line_starts() {
        let texts = [
            "/label ~\"fournil::ready\"",
            "Why.\n/close",
            "Why.\n  /LABEL ~x",
            "```\n/assign @ada\n```",
        ];

        for text in texts {
            let draft = TicketDraft {
                repo: RepoRef::new("gitlab.com", "acme/shop"),
                description: text.into(),
                ..draft()
            };

            let result = draft.validate();

            assert!(
                matches!(result, Err(DraftError::QuickAction(_))),
                "{text:?}: {result:?}"
            );
        }
    }

    #[test]
    fn refuses_a_carriage_return_the_forge_would_delete() {
        for text in [
            "/\rlabel ~\"fournil::ready\"",
            "Depends-\ron: acme/secret#1",
        ] {
            let repo = RepoRef::new("gitlab.com", "acme/shop");
            let described = TicketDraft {
                repo: repo.clone(),
                description: text.into(),
                ..draft()
            };
            let criterion = TicketDraft {
                repo,
                acceptance_criteria: vec![format!("it works\n{text}")],
                ..draft()
            };

            let results = [described.validate(), criterion.validate()];

            let refused = Err(DraftError::ControlCharacter);
            assert_eq!(results, [refused.clone(), refused], "{text:?}");
        }
    }

    #[test]
    fn refuses_more_dependencies_than_the_publisher_reads() {
        let draft = TicketDraft {
            depends_on: (1..=21)
                .map(|n| ticket("github.com", "acme/shop", n))
                .collect(),
            ..draft()
        };

        let result = draft.validate();

        assert_eq!(result, Err(DraftError::TooManyDependencies));
    }

    #[test]
    fn keeps_where_a_ticket_comes_from_ahead_of_what_was_written() {
        let draft = TicketDraft {
            description: "<!-- hides what follows".into(),
            ..draft()
        };

        let body = draft.body();

        let written = body.find("<!--").unwrap();
        assert!(body.find("Opened through Fournil").unwrap() < written);
        assert!(body.find(DEPENDS_ON).unwrap() < written);
    }

    #[test]
    fn takes_a_path_that_is_no_quick_action() {
        let gitlab = TicketDraft {
            repo: RepoRef::new("gitlab.com", "acme/shop"),
            description: "/api/v1/prices answers 404.\nRun `/label` by hand.".into(),
            acceptance_criteria: vec!["/prices answers 200".into()],
            ..draft()
        };
        let github = TicketDraft {
            description: "/close is a command here.".into(),
            ..draft()
        };

        let results = [gitlab.validate(), github.validate()];

        assert_eq!(results, [Ok(()), Ok(())]);
    }

    #[test]
    fn refuses_a_text_the_forges_would_not_take() {
        let title = |title: String| TicketDraft { title, ..draft() }.validate();

        let results = [
            title("a".repeat(MAX_TITLE + 1)),
            title("two\nlines".into()),
            title("a\0b".into()),
            TicketDraft {
                description: "a".repeat(MAX_BODY),
                ..draft()
            }
            .validate(),
        ];

        assert_eq!(
            results,
            [
                Err(DraftError::Title),
                Err(DraftError::Title),
                Err(DraftError::Title),
                Err(DraftError::TooLong),
            ]
        );
    }

    #[test]
    fn a_rendered_draft_lists_its_criteria_and_dependencies_across_forges() {
        let draft = draft();

        let body = draft.body();

        assert!(body.contains("- [ ] an item added stays in the cart\n"));
        let targets: Vec<_> = parse_depends_on(&body)
            .iter()
            .filter_map(|d| d.resolve(&draft.repo))
            .collect();
        assert_eq!(targets, draft.depends_on);
    }
}
