use serde::{Deserialize, Serialize};

use crate::event::Cause;
use crate::ports::forge::{CiStatus, PullRequest, PullRequestState};
use crate::repo::RepoRef;
use crate::ticket::{Comment, DependencyStatus, Issue, TicketId, TicketState};

/// What the puller read from the forges in one pass: the input of one scheduler tick, through
/// the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub taken_at: jiff::Timestamp,
    /// The chain this pass starts: every event of the tick it feeds belongs to it.
    pub cause: Cause,
    pub repositories: Vec<RepositoryObservation>,
    /// The managed repositories the puller could not read: their tickets are unseen, not gone.
    pub unreachable: Vec<RepoRef>,
}

impl Snapshot {
    /// A tick's input when no pass has anything new for it: no ticket is seen, and none is gone.
    #[must_use]
    pub fn empty(at: jiff::Timestamp) -> Self {
        Self {
            taken_at: at,
            cause: Cause::start(),
            repositories: Vec::new(),
            unreachable: Vec::new(),
        }
    }

    /// Whether this pass read `repo`, so that a ticket missing from it is no longer tracked.
    #[must_use]
    pub fn observed(&self, repo: &RepoRef) -> bool {
        self.repositories.iter().any(|r| r.repo == *repo)
    }

    pub fn tickets(&self) -> impl Iterator<Item = &TicketObservation> {
        self.repositories.iter().flat_map(|r| &r.tickets)
    }

    #[must_use]
    pub fn ticket(&self, id: &TicketId) -> Option<&TicketObservation> {
        self.tickets().find(|t| t.issue.ticket == *id)
    }

    /// Whether `id` is a tracked issue, read in full or not.
    #[must_use]
    pub fn tracks(&self, id: &TicketId) -> bool {
        self.repositories
            .iter()
            .any(|r| r.unreadable.contains(id) || r.tickets.iter().any(|t| t.issue.ticket == *id))
    }

    #[must_use]
    pub fn repository(&self, repo: &RepoRef) -> Option<&RepositoryObservation> {
        self.repositories.iter().find(|r| r.repo == *repo)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryObservation {
    pub repo: RepoRef,
    pub tickets: Vec<TicketObservation>,
    /// Tracked issues whose dependencies, comments or pull request could not be read: they
    /// wait for the next pass.
    pub unreadable: Vec<TicketId>,
}

/// A tracked issue and what its next step depends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketObservation {
    pub issue: Issue,
    /// Where each issue of [`Issue::depends_on`] stands.
    pub dependencies: Vec<Dependency>,
    /// In `waiting-user`, the comments since `fournil::ready` was applied; empty otherwise.
    pub comments: Vec<Comment>,
    /// From `publishing` to `awaiting-merge`, the ticket's pull request, if it has one.
    pub pull_request: Option<PullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    pub ticket: TicketId,
    pub status: DependencyStatus,
}

/// What the forge last said of a ticket, tracked or not, as the web UI shows it: neither the
/// issue's body nor its comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketRecord {
    pub ticket: TicketId,
    pub title: String,
    /// `None` once the forge no longer tracks the issue.
    pub tracked: Option<Tracked>,
    /// Where an issue the forge no longer tracks stands; `None` until the forge said.
    pub status: Option<DependencyStatus>,
    pub pull_request: Option<PullRequestRecord>,
}

/// What a tracked issue says beyond its title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracked {
    pub state: TicketState,
    /// The login of who last applied `fournil::ready`.
    pub ready_by: Option<String>,
    pub ready_at: Option<jiff::Timestamp>,
    pub depends_on: Vec<TicketId>,
    /// The profiles its labels name, those a maintainer applied alone.
    pub profiles: Vec<String>,
    /// Every label it carries, whoever applied it.
    pub labels: Vec<String>,
}

impl From<&Issue> for Tracked {
    fn from(issue: &Issue) -> Self {
        Self {
            state: issue.state,
            ready_by: issue.ready_by.as_ref().map(|account| account.login.clone()),
            ready_at: issue.ready_at,
            depends_on: issue.depends_on.clone(),
            profiles: issue
                .profile_labels
                .iter()
                .filter(|label| label.counts())
                .map(|label| label.name.clone())
                .collect(),
            labels: issue.labels.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestRecord {
    pub number: u64,
    pub url: String,
    pub state: PullRequestState,
    pub ci: CiRecord,
    pub auto_merge: bool,
}

/// A [`CiStatus`] without its dates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiRecord {
    None,
    Pending,
    Green,
    Red,
}

impl From<&PullRequest> for PullRequestRecord {
    fn from(pull_request: &PullRequest) -> Self {
        Self {
            number: pull_request.id.number,
            url: pull_request.url.clone(),
            state: pull_request.state,
            ci: match pull_request.ci {
                CiStatus::None => CiRecord::None,
                CiStatus::Pending { .. } => CiRecord::Pending,
                CiStatus::Green => CiRecord::Green,
                CiStatus::Red => CiRecord::Red,
            },
            auto_merge: pull_request.auto_merge,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::{Access, Account, IssueNumber, ProfileLabel};

    fn ticket(issue: u64) -> TicketId {
        TicketId {
            repo: RepoRef::new("github.com", "acme/shop"),
            issue: IssueNumber(issue),
        }
    }

    fn observed(issue: u64) -> TicketObservation {
        TicketObservation {
            issue: Issue {
                ticket: ticket(issue),
                title: "Add a cart".into(),
                body: String::new(),
                author: Account {
                    login: "ada".into(),
                    access: Access::Write,
                },
                state: TicketState::Queued,
                ready_by: None,
                ready_at: None,
                state_since: None,
                depends_on: vec![],
                unresolved_depends_on: vec![],
                edited: None,
                profile_labels: vec![],
                labels: vec![],
            },
            dependencies: vec![],
            comments: vec![],
            pull_request: None,
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            taken_at: "2026-12-13T10:00:00Z".parse().unwrap(),
            cause: Cause::start(),
            repositories: vec![RepositoryObservation {
                repo: RepoRef::new("github.com", "acme/shop"),
                tickets: vec![observed(1)],
                unreadable: vec![ticket(2)],
            }],
            unreachable: vec![RepoRef::new("gitlab.corp.example", "platform/auth")],
        }
    }

    #[test]
    fn tracks_a_ticket_read_in_full_or_left_unreadable() {
        let snapshot = snapshot();

        let tracked = [1, 2, 3].map(|n| snapshot.tracks(&ticket(n)));

        assert_eq!(tracked, [true, true, false]);
    }

    #[test]
    fn has_observed_only_the_repositories_it_could_read() {
        let snapshot = snapshot();

        let observed = [
            RepoRef::new("github.com", "acme/shop"),
            RepoRef::new("gitlab.corp.example", "platform/auth"),
        ]
        .map(|r| snapshot.observed(&r));

        assert_eq!(observed, [true, false]);
    }

    #[test]
    fn finds_a_ticket_read_in_full_only() {
        let snapshot = snapshot();

        let found = [1, 2].map(|n| snapshot.ticket(&ticket(n)).is_some());

        assert_eq!(found, [true, false]);
    }

    #[test]
    fn records_only_the_profiles_a_maintainer_s_label_names() {
        let label = |name: &str, access| ProfileLabel {
            name: name.into(),
            applied_by: Some(Account {
                login: "ada".into(),
                access,
            }),
        };
        let mut issue = observed(1).issue;
        issue.profile_labels = vec![label("fast", Access::Triage), label("costly", Access::Read)];

        let tracked = Tracked::from(&issue);

        assert_eq!(tracked.profiles, ["fast"]);
    }
}
