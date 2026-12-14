//! The forges' current state of the tickets, polled on an interval and kept in memory, so that
//! no API request ever calls a forge.

use std::collections::{HashMap, HashSet};
use std::sync::RwLock;

use domain::config::OperatorConfig;
use domain::ports::PortError;
use domain::ports::forge::{ChangeRequests, PullRequest, PullRequestState, Tickets};
use domain::repo::{ForgeId, RepoRef};
use domain::ticket::{DependencyStatus, Issue, Milestone, TicketId};

use crate::index::EventIndex;

/// What the UI reads of a forge.
pub trait ForgeReader: Tickets + ChangeRequests + 'static {}

impl<T: Tickets + ChangeRequests + 'static> ForgeReader for T {}

#[derive(Debug, Default)]
pub struct ForgeSnapshot {
    /// The open issues carrying a `fournil::*` label, per repository read at least once.
    tracked: HashMap<RepoRef, HashMap<TicketId, Issue>>,
    milestones: HashMap<RepoRef, Vec<Milestone>>,
    /// Every title read since the UI started, those of tickets no longer tracked included.
    titles: HashMap<TicketId, String>,
    milestone_of: HashMap<TicketId, String>,
    pull_requests: HashMap<TicketId, PullRequest>,
    /// Where an issue that is no longer tracked stands.
    statuses: HashMap<TicketId, DependencyStatus>,
}

impl ForgeSnapshot {
    #[must_use]
    pub fn issue(&self, ticket: &TicketId) -> Option<&Issue> {
        self.tracked.get(&ticket.repo)?.get(ticket)
    }

    pub fn tracked(&self) -> impl Iterator<Item = &Issue> {
        self.tracked.values().flat_map(HashMap::values)
    }

    #[must_use]
    pub fn title(&self, ticket: &TicketId) -> Option<&str> {
        self.titles.get(ticket).map(String::as_str)
    }

    #[must_use]
    pub fn milestone_of(&self, ticket: &TicketId) -> Option<&str> {
        self.milestone_of.get(ticket).map(String::as_str)
    }

    #[must_use]
    pub fn pull_request(&self, ticket: &TicketId) -> Option<&PullRequest> {
        self.pull_requests.get(ticket)
    }

    #[must_use]
    pub fn status(&self, ticket: &TicketId) -> Option<DependencyStatus> {
        self.statuses.get(ticket).copied()
    }

    #[must_use]
    pub fn milestones(&self, repo: &RepoRef) -> &[Milestone] {
        self.milestones.get(repo).map_or(&[], Vec::as_slice)
    }

    pub fn set_tracked(&mut self, repo: &RepoRef, issues: Vec<Issue>) {
        for issue in &issues {
            self.titles
                .insert(issue.ticket.clone(), issue.title.clone());
            match &issue.milestone {
                Some(m) => self
                    .milestone_of
                    .insert(issue.ticket.clone(), m.title.clone()),
                None => self.milestone_of.remove(&issue.ticket),
            };
            self.statuses.remove(&issue.ticket);
        }
        self.tracked.insert(
            repo.clone(),
            issues.into_iter().map(|i| (i.ticket.clone(), i)).collect(),
        );
    }
}

impl ForgeSnapshot {
    pub fn set_milestones(&mut self, repo: RepoRef, milestones: Vec<Milestone>) {
        self.milestones.insert(repo, milestones);
    }

    pub fn set_pull_request(&mut self, ticket: TicketId, pull_request: Option<PullRequest>) {
        match pull_request {
            Some(pr) => self.pull_requests.insert(ticket, pr),
            None => self.pull_requests.remove(&ticket),
        };
    }

    pub fn set_status(&mut self, ticket: TicketId, status: DependencyStatus) {
        self.statuses.insert(ticket, status);
    }
}

/// The calls one pass makes beyond the lists of each repository.
#[derive(Debug, Default)]
struct Plan {
    pull_requests: Vec<TicketId>,
    statuses: Vec<TicketId>,
}

/// What to ask of each ticket: the pull request of a tracked ticket that has one, or of an
/// earlier ticket whose pull request may still change, and where an issue no longer tracked
/// stands until it is closed.
fn plan(config: &OperatorConfig, index: &EventIndex, snapshot: &ForgeSnapshot) -> Plan {
    let mut plan = Plan::default();
    let mut seen = HashSet::new();
    let tracked = snapshot.tracked().map(|i| &i.ticket);
    let logged = index.tickets().map(|(t, _)| t);
    for ticket in tracked.chain(logged) {
        if config.repository(&ticket.repo).is_none() || !seen.insert(ticket.clone()) {
            continue;
        }
        let history = index.ticket(ticket);
        let has_pull_request = snapshot.pull_request(ticket).is_some()
            || history.is_some_and(|h| h.pull_request.is_some() || h.branch.is_some());
        let is_tracked = snapshot.issue(ticket).is_some();
        let settled = snapshot
            .pull_request(ticket)
            .is_some_and(|pr| pr.state != PullRequestState::Open);
        if has_pull_request && (is_tracked || !settled) {
            plan.pull_requests.push(ticket.clone());
        }
        let read_once = snapshot.tracked.contains_key(&ticket.repo);
        let closed = matches!(
            snapshot.status(ticket),
            Some(
                DependencyStatus::Merged | DependencyStatus::Closed | DependencyStatus::NotPlanned
            )
        );
        if read_once && !is_tracked && !closed {
            plan.statuses.push(ticket.clone());
        }
    }
    plan
}

/// Whether to go on asking `forge` in this pass: not once it rate-limits.
fn keep_asking(
    limited: &mut HashSet<ForgeId>,
    forge: &ForgeId,
    what: &'static str,
    error: &PortError,
) {
    if matches!(error, PortError::RateLimited { .. }) {
        tracing::warn!(%forge, what, "the forge rate-limits the UI, skipping it until the next poll");
        limited.insert(forge.clone());
    } else {
        tracing::warn!(%forge, what, %error, "cannot read the forge");
    }
}

/// One pass over every managed repository and the tickets the log and the forge know of.
pub async fn poll(
    forge: &impl ForgeReader,
    config: &OperatorConfig,
    index: &RwLock<EventIndex>,
    snapshot: &RwLock<ForgeSnapshot>,
) {
    let mut limited = HashSet::new();
    for repo in config
        .projects
        .iter()
        .flat_map(|p| &p.repositories)
        .map(domain::config::RepositoryConfig::repo)
    {
        if limited.contains(&repo.forge) {
            continue;
        }
        match forge.tracked_issues(&repo).await {
            Ok(issues) => {
                tracing::debug!(%repo, issues = issues.len(), "tracked issues read");
                write(snapshot).set_tracked(&repo, issues);
            }
            Err(error) => keep_asking(&mut limited, &repo.forge, "tracked issues", &error),
        }
        if limited.contains(&repo.forge) {
            continue;
        }
        match forge.milestones(&repo).await {
            Ok(milestones) => {
                tracing::debug!(%repo, milestones = milestones.len(), "milestones read");
                write(snapshot).set_milestones(repo, milestones);
            }
            Err(error) => keep_asking(&mut limited, &repo.forge, "milestones", &error),
        }
    }
    let plan = {
        let index = index
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = snapshot
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plan(config, &index, &snapshot)
    };
    for ticket in plan.pull_requests {
        if limited.contains(&ticket.repo.forge) {
            continue;
        }
        match forge.pull_request(&ticket).await {
            Ok(pr) => {
                tracing::debug!(%ticket, number = pr.as_ref().map(|p| p.id.number), "pull request read");
                write(snapshot).set_pull_request(ticket, pr);
            }
            Err(error) => keep_asking(&mut limited, &ticket.repo.forge, "pull request", &error),
        }
    }
    for ticket in plan.statuses {
        if limited.contains(&ticket.repo.forge) {
            continue;
        }
        match forge.dependency(&ticket).await {
            Ok(status) => {
                tracing::debug!(%ticket, ?status, "untracked issue read");
                write(snapshot).set_status(ticket, status);
            }
            Err(error) => keep_asking(&mut limited, &ticket.repo.forge, "issue", &error),
        }
    }
}

fn write(snapshot: &RwLock<ForgeSnapshot>) -> std::sync::RwLockWriteGuard<'_, ForgeSnapshot> {
    snapshot
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
pub(crate) mod tests;
