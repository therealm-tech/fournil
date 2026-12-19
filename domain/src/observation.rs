use serde::{Deserialize, Serialize};

use crate::event::Cause;
use crate::ports::forge::PullRequest;
use crate::repo::RepoRef;
use crate::ticket::{Comment, DependencyStatus, Issue, Milestone, TicketId};

/// What the puller read from the forges in one pass: the input of one scheduler tick.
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
    pub milestones: Vec<Milestone>,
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
    /// The dependency's milestone when it is a tracked issue, which tells whether it waits on a
    /// milestone that is not active yet.
    pub milestone: Option<Milestone>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::{Access, Account, IssueNumber, TicketState};

    fn ticket(issue: u64) -> TicketId {
        TicketId {
            repo: RepoRef::new("github", "acme/shop"),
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
                milestone: None,
                depends_on: vec![],
                unresolved_depends_on: vec![],
                profile_labels: vec![],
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
                repo: RepoRef::new("github", "acme/shop"),
                milestones: vec![],
                tickets: vec![observed(1)],
                unreadable: vec![ticket(2)],
            }],
            unreachable: vec![RepoRef::new("corp", "platform/auth")],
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
            RepoRef::new("github", "acme/shop"),
            RepoRef::new("corp", "platform/auth"),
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
}
