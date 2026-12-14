//! The forges' current state of the tickets, polled on an interval and kept in memory, so that
//! no API request ever calls a forge.

use std::collections::{HashMap, HashSet};
use std::sync::RwLock;

use domain::config::OperatorConfig;
use domain::ports::PortError;
use domain::ports::forge::{
    Accounts, ChangeRequests, CiStatus, PublishedRelease, PullRequest, PullRequestId,
    PullRequestState, Releases, Repositories, Tickets,
};
use domain::release::{self, Release, Version};
use domain::repo::{ForgeId, RepoRef};
use domain::ticket::{DependencyStatus, Issue, Milestone, TicketId};

use crate::index::EventIndex;

/// What the UI reads of a forge, and asks of it about the people reading the UI.
pub trait ForgeReader:
    Tickets + ChangeRequests + Releases + Repositories + Accounts + 'static
{
}

impl<T: Tickets + ChangeRequests + Releases + Repositories + Accounts + 'static> ForgeReader for T {}

/// A release by its repository and its version as the log writes it.
type ReleaseKey = (RepoRef, String);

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
    /// The note between the markers of each release pull request waiting for a merge, `None`
    /// once a person removed them.
    release_notes: HashMap<ReleaseKey, Option<String>>,
    published: HashMap<ReleaseKey, PublishedRelease>,
    /// The repositories whose latest published release was looked for at least once.
    releases_read: HashSet<RepoRef>,
    /// When a poll first found the active milestone of a repository complete, by its id.
    complete_since: HashMap<(RepoRef, u64), jiff::Timestamp>,
    default_ci: HashMap<RepoRef, CiStatus>,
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

    /// The note of the release pull request as it stands, `None` before it is read or once a
    /// person removed its markers.
    #[must_use]
    pub fn release_note(&self, repo: &RepoRef, version: &str) -> Option<&str> {
        self.release_notes
            .get(&(repo.clone(), version.to_owned()))?
            .as_deref()
    }

    #[must_use]
    pub fn published(&self, repo: &RepoRef, version: &str) -> Option<&PublishedRelease> {
        self.published.get(&(repo.clone(), version.to_owned()))
    }

    /// Whether the releases of `repo` the forge published were looked for.
    #[must_use]
    pub fn releases_read(&self, repo: &RepoRef) -> bool {
        self.releases_read.contains(repo)
    }

    #[must_use]
    pub fn complete_since(&self, repo: &RepoRef, milestone: u64) -> Option<jiff::Timestamp> {
        self.complete_since.get(&(repo.clone(), milestone)).copied()
    }

    #[must_use]
    pub fn default_ci(&self, repo: &RepoRef) -> Option<CiStatus> {
        self.default_ci.get(repo).copied()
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

    pub fn set_release_note(&mut self, release: &Release, note: Option<String>) {
        self.release_notes.insert(key(release), note);
    }

    pub fn set_published(&mut self, release: &Release, published: PublishedRelease) {
        self.published.insert(key(release), published);
    }

    pub fn set_releases_read(&mut self, repo: RepoRef) {
        self.releases_read.insert(repo);
    }

    /// Notes whether the active milestone of `repo` is complete as of `now`: the time it was
    /// first found so stays until it is not.
    pub fn set_complete(&mut self, repo: &RepoRef, milestone: &Milestone, now: jiff::Timestamp) {
        let key = (repo.clone(), milestone.id);
        if release::complete(milestone) {
            self.complete_since.entry(key).or_insert(now);
        } else {
            self.complete_since.remove(&key);
        }
    }

    pub fn set_default_ci(&mut self, repo: RepoRef, ci: CiStatus) {
        self.default_ci.insert(repo, ci);
    }

    /// The highest version of `repo` the log or the forge says is published.
    #[must_use]
    pub fn released(&self, index: &EventIndex, repo: &RepoRef) -> Option<Version> {
        let logged = index
            .releases()
            .filter(|((r, _), history)| r == repo && history.published.is_some())
            .map(|((_, version), _)| version);
        let read = self
            .published
            .keys()
            .filter(|(r, _)| r == repo)
            .map(|(_, v)| v);
        logged.chain(read).filter_map(|v| v.parse().ok()).max()
    }
}

fn key(release: &Release) -> ReleaseKey {
    (release.repo.clone(), release.version.to_string())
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

/// The forge reads one pass makes for the releases.
#[derive(Debug, Default)]
struct ReleasePlan {
    /// The release pull requests waiting for a merge, whose body holds the note.
    bodies: Vec<(Release, u64)>,
    /// The releases the log says are published, whose notes were not read.
    notes: Vec<Release>,
    /// Per repository, its closed milestones above its latest known release, highest first:
    /// read until one is published.
    unreleased: Vec<(RepoRef, Vec<Release>)>,
}

fn release_plan(
    config: &OperatorConfig,
    index: &EventIndex,
    snapshot: &ForgeSnapshot,
) -> ReleasePlan {
    let mut plan = ReleasePlan::default();
    for ((repo, version), history) in index.releases() {
        let Ok(version) = version.parse::<Version>() else {
            continue;
        };
        if config.repository(repo).is_none() {
            continue;
        }
        let release = Release {
            repo: repo.clone(),
            version,
        };
        match (&history.published, &history.pull_request) {
            (Some(_), _) if snapshot.published.contains_key(&key(&release)) => {}
            (Some(_), _) => plan.notes.push(release),
            (None, Some(pull_request))
                if history
                    .stuck
                    .as_ref()
                    .is_none_or(|(_, at)| *at < pull_request.opened_at) =>
            {
                plan.bodies.push((release, pull_request.number));
            }
            _ => {}
        }
    }
    for repo in managed(config) {
        let released = snapshot.released(index, &repo);
        let unreleased = release::by_version_desc(snapshot.milestones(&repo))
            .into_iter()
            .filter(|(version, m)| !m.open && released.as_ref().is_none_or(|r| version > r))
            .map(|(version, _)| Release {
                repo: repo.clone(),
                version,
            })
            .collect();
        plan.unreleased.push((repo, unreleased));
    }
    plan
}

fn managed(config: &OperatorConfig) -> impl Iterator<Item = RepoRef> {
    config
        .projects
        .iter()
        .flat_map(|p| &p.repositories)
        .map(domain::config::RepositoryConfig::repo)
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
    for repo in managed(config) {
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
    poll_releases(forge, config, index, snapshot, &mut limited).await;
}

/// Where each release stands on the forge: the note of its pull request, the notes of the
/// published one, and what the next release of each repository waits on.
async fn poll_releases(
    forge: &impl ForgeReader,
    config: &OperatorConfig,
    index: &RwLock<EventIndex>,
    snapshot: &RwLock<ForgeSnapshot>,
    limited: &mut HashSet<ForgeId>,
) {
    let now = jiff::Timestamp::now();
    for repo in managed(config) {
        let active = {
            let mut snapshot = write(snapshot);
            let active = release::active(snapshot.milestones(&repo)).map(|(_, m)| m.clone());
            if let Some(milestone) = &active {
                snapshot.set_complete(&repo, milestone, now);
            }
            active
        };
        if active.is_none() || limited.contains(&repo.forge) {
            continue;
        }
        let ci = match forge.repository(&repo).await {
            Ok(info) => forge.commit_ci(&repo, &info.default_head).await,
            Err(error) => Err(error),
        };
        match ci {
            Ok(ci) => {
                tracing::debug!(%repo, ?ci, "default branch CI read");
                write(snapshot).set_default_ci(repo, ci);
            }
            Err(error) => keep_asking(limited, &repo.forge, "default branch CI", &error),
        }
    }
    let plan = {
        let index = index
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = snapshot
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        release_plan(config, &index, &snapshot)
    };
    for (release, number) in plan.bodies {
        if limited.contains(&release.repo.forge) {
            continue;
        }
        let id = PullRequestId {
            repo: release.repo.clone(),
            number,
        };
        match forge.pull_request_body(&id).await {
            Ok(body) => {
                let note = release::note_in(&body);
                tracing::debug!(%release, markers = note.is_some(), "release pull request read");
                write(snapshot).set_release_note(&release, note);
            }
            Err(error) => keep_asking(limited, &release.repo.forge, "release pull request", &error),
        }
    }
    for release in plan.notes {
        if limited.contains(&release.repo.forge) {
            continue;
        }
        match forge.published_release(&release.repo, &release.tag()).await {
            Ok(Some(published)) => write(snapshot).set_published(&release, published),
            Ok(None) => tracing::debug!(%release, "no release on the forge yet"),
            Err(error) => keep_asking(limited, &release.repo.forge, "release", &error),
        }
    }
    for (repo, unreleased) in plan.unreleased {
        for release in unreleased {
            if limited.contains(&release.repo.forge) {
                break;
            }
            match forge.published_release(&release.repo, &release.tag()).await {
                Ok(Some(published)) => {
                    tracing::debug!(%release, "latest published release read");
                    write(snapshot).set_published(&release, published);
                    break;
                }
                Ok(None) => {}
                Err(error) => keep_asking(limited, &release.repo.forge, "release", &error),
            }
        }
        if !limited.contains(&repo.forge) {
            write(snapshot).set_releases_read(repo);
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
