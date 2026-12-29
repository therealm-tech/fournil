//! Reads the forge and turns what it finds into observations.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::{Duration, Instant};

use domain::event::{Cause, NewEvent, Source, TicketObserved, ticket_version};
use domain::observation::{
    Dependency, PullRequestRecord, RepositoryObservation, Snapshot, TicketObservation,
    TicketRecord, Tracked,
};
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, MAX_REQUESTED_TEXT, PullRequestState, Tickets};
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::ticket::{DependencyStatus, Issue, TicketId, TicketState};
use futures_util::future::join_all;
use tracing::{debug, warn};
use uuid::Uuid;

/// How long the questions only the web UI needs answered may take in a pass, beyond the one
/// under way: the next pass starts with those left, so that none waits for ever.
const FOLLOW_UP: Duration = Duration::from_secs(10);

/// How long a pass gives each forge connection to read its repositories, then its tickets: one whose
/// forge hangs holds back the others no longer, and the next pass starts with what this one did not
/// get to.
const CONNECTION_TIME: Duration = Duration::from_secs(30);

/// How many passes go by before what took the whole time of one takes its turn again: until then it
/// comes after the others, with the time they leave.
const SLOW_PASSES: u32 = 20;

/// How many calls in a row may fail for want of an answer before a pass leaves the connection.
const MAX_FAILURES: u32 = 3;

/// The most text a ticket may hold, its body and the answers to its questions together: far more
/// than people write, and little enough that no ticket fills the memory or the database.
const MAX_TEXT: usize = 4 * 1024 * 1024;

/// Longer than any marker fournil writes: past it, a stranger hides text in a made-up one.
const MAX_MARKER: usize = 256;

/// Where the puller keeps what it read, for the scheduler and the web UI.
#[cfg_attr(test, mockall::automock)]
pub trait Observations: Send + Sync {
    /// The workspaces whose repositories this puller reads in its next pass: the other pullers have
    /// the rest.
    fn share(&self) -> impl Future<Output = PortResult<BTreeSet<Uuid>>> + Send;

    /// The time on the clock the scheduler compares a pass with.
    fn now(&self) -> impl Future<Output = PortResult<jiff::Timestamp>> + Send;

    /// Hands `snapshot` to the scheduler, in place of the earlier one of its repositories.
    fn publish(&self, snapshot: &Snapshot) -> impl Future<Output = PortResult<()>> + Send;

    /// The records of `tracked`, and of every other ticket the forge may still say something
    /// new of: its issue or its pull request is not known to be closed.
    fn known(
        &self,
        tracked: &[TicketId],
    ) -> impl Future<Output = PortResult<Vec<TicketRecord>>> + Send;

    /// Keeps `records` as read at `at`, each over the earlier one of its ticket, and removes
    /// the tickets of `gone`, which their forge no longer has.
    fn record(
        &self,
        at: jiff::Timestamp,
        records: &[TicketRecord],
        gone: &[TicketId],
    ) -> impl Future<Output = PortResult<()>> + Send;
}

/// A repository some workspace manages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Managed {
    pub repo: RepoRef,
    pub workspace: Uuid,
    /// The forge connection it is read through, which its forge counts the requests of.
    pub connection: Uuid,
}

/// The repositories to read, which the workspaces' admins change at any time.
#[cfg_attr(test, mockall::automock)]
pub trait Holdings: Send + Sync {
    fn managed(&self) -> impl Future<Output = PortResult<Vec<Managed>>> + Send;
}

/// Reads its share of the repositories the workspaces manage, and never decides anything.
pub struct Puller<F, L, O, H> {
    forge: F,
    events: L,
    observations: O,
    holdings: H,
    follow_up: Duration,
    /// The first ticket the last pass had no time to ask about.
    left: Option<TicketId>,
    last_seen: BTreeMap<TicketId, TicketState>,
    connection_time: Duration,
    /// In which order each connection's repositories, and their tickets, are read.
    repositories: BTreeMap<Uuid, Rotation<RepoRef>>,
    tickets: BTreeMap<Uuid, Rotation<TicketId>>,
}

/// What one pass read: the scheduler's snapshot, and what [`Puller::keep`] needs beside it.
#[derive(Debug)]
pub struct Pass {
    pub snapshot: Snapshot,
    /// Every tracked issue read, those left out of the snapshot as unreadable included.
    issues: Vec<(TicketId, String, Tracked)>,
    managed: BTreeMap<RepoRef, Managed>,
    /// The connections whose forge answers no more in this pass.
    silent: BTreeSet<Uuid>,
}

/// What a pass may still ask of a forge connection.
struct Turn {
    until: tokio::time::Instant,
    failures: u32,
    late: bool,
    limited: bool,
}

impl Turn {
    fn new(time: Duration) -> Self {
        Self {
            until: tokio::time::Instant::now() + time,
            failures: 0,
            late: false,
            limited: false,
        }
    }

    /// The turn for the next kind of questions, which a rate limit alone still ends.
    fn renew(&mut self, time: Duration) {
        *self = Self {
            limited: self.limited,
            ..Self::new(time)
        };
    }

    /// The answer to `question`, or `None` without asking it once the turn is over.
    async fn ask<T>(
        &mut self,
        question: impl AsyncFnOnce() -> PortResult<T>,
    ) -> Option<PortResult<T>> {
        if self.is_over() {
            return None;
        }
        let Ok(answer) = tokio::time::timeout_at(self.until, question()).await else {
            self.late = true;
            return Some(Err(PortError::Transient(
                "the forge did not answer in the time a pass gives it".into(),
            )));
        };
        match &answer {
            Err(PortError::RateLimited { .. }) => self.limited = true,
            Err(PortError::Transient(_)) => self.failures += 1,
            Ok(_) | Err(_) => self.failures = 0,
        }
        Some(answer)
    }

    fn is_over(&self) -> bool {
        self.late || self.limited || self.failures >= MAX_FAILURES
    }
}

fn silent_in(turns: &BTreeMap<Uuid, Turn>) -> BTreeSet<Uuid> {
    let over = turns.iter().filter(|(_, turn)| turn.is_over());
    over.map(|(connection, _)| *connection).collect()
}

/// The `items` of each connection, with its turn.
fn by_connection<T>(
    items: Vec<T>,
    turns: &mut BTreeMap<Uuid, Turn>,
    connection: impl Fn(&T) -> Uuid,
) -> Vec<(Uuid, &mut Turn, Vec<T>)> {
    let mut grouped: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for item in items {
        grouped.entry(connection(&item)).or_default().push(item);
    }
    turns
        .iter_mut()
        .filter_map(|(id, turn)| Some((*id, turn, grouped.remove(id)?)))
        .collect()
}

/// The order in which the passes read what a connection holds, so that each is read in the end:
/// what one pass did not read comes first in the next, which starts as it did otherwise.
#[derive(Debug)]
struct Rotation<K> {
    start: Option<K>,
    /// Whether the pass did not read something: `start` is the first of it.
    short: bool,
    /// What took the whole time of a pass, with the passes left before it takes its turn again.
    slow: BTreeMap<K, u32>,
}

impl<K> Default for Rotation<K> {
    fn default() -> Self {
        Self {
            start: None,
            short: false,
            slow: BTreeMap::new(),
        }
    }
}

impl<K: Ord + Clone> Rotation<K> {
    /// Puts `items` in the order of a new pass.
    fn arrange<T>(&mut self, items: &mut [T], key: impl Fn(&T) -> &K) {
        self.slow.retain(|_, passes| {
            *passes -= 1;
            *passes > 0
        });
        items.sort_unstable_by(|a, b| key(a).cmp(key(b)));
        if let Some(start) = &self.start {
            let start = items.partition_point(|item| key(item) < start);
            items.rotate_left(start);
        }
        items.sort_by_key(|item| self.slow.contains_key(key(item)));
        self.start = items.first().map(|item| key(item).clone());
        self.short = false;
    }

    /// Records that the pass ended without `item`, the first it was to read when `had_it_all`:
    /// only then did it have all the time, and is it known to be slow.
    fn missed(&mut self, item: &K, had_it_all: bool) {
        if self.slow.contains_key(item) {
            return;
        }
        if had_it_all {
            self.slow.insert(item.clone(), SLOW_PASSES);
        } else if !self.short {
            self.start = Some(item.clone());
            self.short = true;
        }
    }
}

struct RepositoryRead {
    repo: RepoRef,
    issues: Vec<Issue>,
}

impl<F, L, O, H> Puller<F, L, O, H>
where
    F: Tickets + ChangeRequests,
    L: EventLog,
    O: Observations,
    H: Holdings,
{
    #[must_use]
    pub fn new(forge: F, events: L, observations: O, holdings: H) -> Self {
        Self {
            forge,
            events,
            observations,
            holdings,
            follow_up: FOLLOW_UP,
            left: None,
            last_seen: BTreeMap::new(),
            connection_time: CONNECTION_TIME,
            repositories: BTreeMap::new(),
            tickets: BTreeMap::new(),
        }
    }

    /// One pass over the puller's share of the repositories, handed to the scheduler. `None` when
    /// it has none, or when the database could not share or list them, date the pass or take it:
    /// the scheduler waits for the next one.
    pub async fn pass(&mut self) -> Option<Pass> {
        let workspaces = match self.observations.share().await {
            Ok(workspaces) => workspaces,
            Err(error) => {
                warn!(%error, "cannot share the workspaces with the other pullers, skipping the pass");
                return None;
            }
        };
        if workspaces.is_empty() {
            debug!("no workspace for this puller, skipping the pass");
            self.last_seen.clear();
            return None;
        }
        // Before the first read: the scheduler leaves out a pass that may have read a ticket
        // before it wrote to it.
        let now = match self.observations.now().await {
            Ok(now) => now,
            Err(error) => {
                warn!(%error, "cannot date the pass, skipping it");
                return None;
            }
        };
        let mut managed = match self.holdings.managed().await {
            Ok(managed) => managed,
            Err(error) => {
                warn!(%error, "cannot read which repositories the workspaces manage, skipping the pass");
                return None;
            }
        };
        managed.retain(|m| workspaces.contains(&m.workspace));
        let pass = self.pull(now, &managed).await;
        if let Err(error) = self.observations.publish(&pass.snapshot).await {
            warn!(%error, "cannot hand the pass to the scheduler, which waits for the next");
            return None;
        }
        Some(pass)
    }

    /// One pass over the forges. A repository or a ticket that cannot be read is reported as
    /// such, never as gone.
    async fn pull(&mut self, now: jiff::Timestamp, managed: &[Managed]) -> Pass {
        let managed: BTreeMap<_, _> = managed
            .iter()
            .map(|m| (m.repo.clone(), m.clone()))
            .collect();
        // Another puller may have seen those of the others move meanwhile.
        self.last_seen
            .retain(|ticket, _| managed.contains_key(&ticket.repo));
        let mut turns = managed
            .values()
            .map(|m| (m.connection, Turn::new(self.connection_time)))
            .collect::<BTreeMap<_, _>>();
        let (read, unreachable) = self.read_repositories(&managed, &mut turns).await;
        let mut silent = silent_in(&turns);
        for turn in turns.values_mut() {
            turn.renew(self.connection_time);
        }
        let tracked: BTreeSet<_> = read
            .iter()
            .flat_map(|r| &r.issues)
            .map(|i| i.ticket.clone())
            .collect();
        let issues: Vec<_> = read
            .iter()
            .flat_map(|r| &r.issues)
            .map(|i| (i.ticket.clone(), i.title.clone(), Tracked::from(i)))
            .collect();

        let mut repositories: BTreeMap<_, _> = read
            .iter()
            .map(|r| {
                let repository = RepositoryObservation {
                    repo: r.repo.clone(),
                    tickets: Vec::new(),
                    unreadable: Vec::new(),
                };
                (r.repo.clone(), repository)
            })
            .collect();
        let read = read.into_iter().flat_map(|r| r.issues).collect();
        let observed = self.observe_all(read, &tracked, &managed, &mut turns).await;
        for (ticket, observation) in observed {
            let Some(repository) = repositories.get_mut(&ticket.repo) else {
                continue;
            };
            match observation {
                Some(observation) => repository.tickets.push(observation),
                None => repository.unreadable.push(ticket),
            }
        }

        silent.append(&mut silent_in(&turns));

        let snapshot = Snapshot {
            taken_at: now,
            cause: Cause::start(),
            repositories: repositories.into_values().collect(),
            unreachable,
        };
        self.record(&snapshot).await;
        Pass {
            snapshot,
            issues,
            managed,
            silent,
        }
    }

    /// Keeps what `pass` read of each ticket, for the web UI, and asks the forge what the
    /// scheduler does not need: where an issue that is no longer tracked stands, and the pull
    /// request of a ticket whose state has none, until both are closed. Called once the
    /// scheduler has the snapshot, so that it does not wait for this.
    pub async fn keep(&mut self, pass: &Pass) {
        if let Err(error) = self.try_keep(pass).await {
            warn!(%error, "cannot keep what the forges said, the web UI shows the previous pass");
        }
    }

    async fn try_keep(&mut self, pass: &Pass) -> PortResult<()> {
        let Pass {
            snapshot,
            issues,
            managed,
            silent,
        } = pass;
        let tickets: Vec<_> = issues.iter().map(|(ticket, ..)| ticket.clone()).collect();
        let mut known: BTreeMap<_, _> = self
            .observations
            .known(&tickets)
            .await?
            .into_iter()
            .map(|record| (record.ticket.clone(), record))
            .collect();
        let mut asking = Asking {
            forge: &self.forge,
            managed,
            limited: silent.clone(),
            started: Instant::now(),
            follow_up: self.follow_up,
            left: None,
        };
        let mut gone = Vec::new();
        let read: BTreeMap<_, _> = issues.iter().map(|issue| (&issue.0, issue)).collect();
        let mut tickets: Vec<_> = tickets.into_iter().chain(known.keys().cloned()).collect();
        tickets.sort_unstable();
        tickets.dedup();
        if let Some(left) = &self.left {
            let start = tickets.partition_point(|ticket| ticket < left);
            tickets.rotate_left(start);
        }
        let mut records = Vec::with_capacity(tickets.len());
        for ticket in tickets {
            let earlier = known.remove(&ticket);
            if let Some((_, title, tracked)) = read.get(&ticket) {
                let earlier = earlier.and_then(|r| r.pull_request);
                let pull_request = match snapshot.ticket(&ticket) {
                    Some(seen) if has_pull_request(tracked.state) => {
                        seen.pull_request.as_ref().map(Into::into)
                    }
                    Some(_) if earlier.is_some() && !asking.leaves(&ticket) => {
                        asking.pull_request(&ticket).await.unwrap_or(earlier)
                    }
                    _ => earlier,
                };
                records.push(TicketRecord {
                    ticket,
                    title: title.clone(),
                    tracked: Some(tracked.clone()),
                    status: None,
                    pull_request,
                });
            } else if let Some(record) = earlier.filter(|_| snapshot.observed(&ticket.repo)) {
                match asking.follow(record).await {
                    Some(record) => records.push(record),
                    None => gone.push(ticket),
                }
            }
        }
        self.left = asking.left;
        debug!(
            tickets = records.len(),
            gone = gone.len(),
            "keeping what the forges said"
        );
        self.observations
            .record(snapshot.taken_at, &records, &gone)
            .await
    }

    /// Reads the repositories of every connection at once, those of one connection in turn.
    async fn read_repositories(
        &mut self,
        managed: &BTreeMap<RepoRef, Managed>,
        turns: &mut BTreeMap<Uuid, Turn>,
    ) -> (Vec<RepositoryRead>, Vec<RepoRef>) {
        let forge = &self.forge;
        let mut rotations = std::mem::take(&mut self.repositories);
        let reads = by_connection(managed.values().collect(), turns, |m| m.connection);
        let reads = reads
            .into_iter()
            .map(|(connection, turn, repos)| {
                let rotation = rotations.remove(&connection).unwrap_or_default();
                (connection, turn, repos, rotation)
            })
            .map(async |(connection, turn, mut repos, mut rotation)| {
                rotation.arrange(&mut repos, |m| &m.repo);
                let mut read = Vec::with_capacity(repos.len());
                let mut unreachable = Vec::new();
                for (place, Managed { repo, .. }) in repos.into_iter().enumerate() {
                    match turn.ask(async || forge.tracked_issues(repo).await).await {
                        Some(Ok(issues)) => {
                            debug!(%repo, issues = issues.len(), "read");
                            read.push(RepositoryRead {
                                repo: repo.clone(),
                                issues,
                            });
                            continue;
                        }
                        Some(Err(error)) => {
                            warn!(%repo, %error, "cannot read the repository");
                            if turn.late {
                                rotation.missed(repo, place == 0);
                            }
                        }
                        None => {
                            debug!(%repo, "skipped, its connection answers no more in this pass");
                            rotation.missed(repo, false);
                        }
                    }
                    unreachable.push(repo.clone());
                }
                (connection, read, unreachable, rotation)
            })
            .collect::<Vec<_>>();
        let (mut read, mut unreachable) = (Vec::new(), Vec::new());
        for (connection, some, missed, rotation) in join_all(reads).await {
            read.extend(some);
            unreachable.extend(missed);
            self.repositories.insert(connection, rotation);
        }
        read.sort_unstable_by(|a, b| a.repo.cmp(&b.repo));
        unreachable.sort_unstable();
        (read, unreachable)
    }

    /// Observes the issues of every connection at once, those of one connection in turn. A ticket
    /// that cannot be read comes without its observation.
    async fn observe_all(
        &mut self,
        issues: Vec<Issue>,
        tracked: &BTreeSet<TicketId>,
        managed: &BTreeMap<RepoRef, Managed>,
        turns: &mut BTreeMap<Uuid, Turn>,
    ) -> BTreeMap<TicketId, Option<TicketObservation>> {
        let mut rotations = std::mem::take(&mut self.tickets);
        let this = &*self;
        let issues = by_connection(issues, turns, |issue| {
            managed[&issue.ticket.repo].connection
        });
        let observing = issues
            .into_iter()
            .map(|(connection, turn, issues)| {
                let rotation = rotations.remove(&connection).unwrap_or_default();
                (connection, turn, issues, rotation)
            })
            .map(async |(connection, turn, mut issues, mut rotation)| {
                rotation.arrange(&mut issues, |issue| &issue.ticket);
                let mut seen = Vec::with_capacity(issues.len());
                for (place, issue) in issues.into_iter().enumerate() {
                    let ticket = issue.ticket.clone();
                    let observed = match turn.ask(async || this.observe(issue, tracked, managed).await).await {
                        Some(Ok(observation)) if text_size(&observation) > MAX_TEXT => {
                            warn!(%ticket, max = MAX_TEXT, "the ticket holds too much text, it waits until some is removed");
                            None
                        }
                        Some(Ok(observation)) => Some(observation),
                        Some(Err(error)) => {
                            warn!(%ticket, %error, "cannot read the ticket, it waits for the next pass");
                            if turn.late {
                                rotation.missed(&ticket, place == 0);
                            }
                            None
                        }
                        None => {
                            debug!(%ticket, "skipped, its connection answers no more in this pass");
                            rotation.missed(&ticket, false);
                            None
                        }
                    };
                    seen.push((ticket, observed));
                }
                (connection, seen, rotation)
            })
            .collect::<Vec<_>>();
        let mut observations = BTreeMap::new();
        for (connection, seen, rotation) in join_all(observing).await {
            observations.extend(seen);
            rotations.insert(connection, rotation);
        }
        // One whose repositories could not be read this time keeps its place.
        rotations.retain(|connection, _| turns.contains_key(connection));
        self.tickets = rotations;
        observations
    }

    async fn observe(
        &self,
        mut issue: Issue,
        tracked: &BTreeSet<TicketId>,
        managed: &BTreeMap<RepoRef, Managed>,
    ) -> Result<TicketObservation, PortError> {
        // The scheduler stops the ticket and reads none of this, which an edit could make
        // unreadable: a ticket that waits for a next pass would keep its run.
        if issue.edited.is_some() {
            issue.body.clear();
            issue.depends_on.clear();
            issue.unresolved_depends_on.clear();
        }
        let workspace_of = |repo: &RepoRef| managed.get(repo).map(|m| m.workspace);
        let workspace = workspace_of(&issue.ticket.repo);
        let mut dependencies = Vec::with_capacity(issue.depends_on.len());
        for target in &issue.depends_on {
            let shared = workspace_of(&target.repo) == workspace;
            dependencies.push(self.dependency(target, shared, tracked).await?);
        }
        let comments = if issue.state == TicketState::WaitingUser && issue.edited.is_none() {
            self.forge.comments(&issue.ticket, issue.ready_at).await?
        } else {
            Vec::new()
        };
        let pull_request = if has_pull_request(issue.state) {
            self.forge.pull_request(&issue.ticket).await?
        } else {
            None
        };
        debug!(
            ticket = %issue.ticket,
            state = %issue.state,
            dependencies = dependencies.len(),
            comments = comments.len(),
            pull_request = pull_request.as_ref().map(|p| p.url.as_str()),
            "observed"
        );
        let mut observed = TicketObservation {
            issue,
            dependencies,
            comments,
            pull_request,
        };
        trim(&mut observed);
        Ok(observed)
    }

    /// A tracked dependency is open by definition. So is one the ticket's workspace does not
    /// manage, which `shared` tells: no credential of the workspace asks about it, and the
    /// scheduler refuses it whatever its status.
    async fn dependency(
        &self,
        target: &TicketId,
        shared: bool,
        tracked: &BTreeSet<TicketId>,
    ) -> Result<Dependency, PortError> {
        if !shared || tracked.contains(target) {
            return Ok(Dependency {
                ticket: target.clone(),
                status: DependencyStatus::Open,
            });
        }
        let status = self.forge.dependency(target).await?;
        debug!(dependency = %target, ?status, "read");
        Ok(Dependency {
            ticket: target.clone(),
            status,
        })
    }

    /// Logs a ticket the first time it is seen in a state, and forgets the tickets gone from
    /// a repository read in full.
    async fn record(&mut self, snapshot: &Snapshot) {
        self.last_seen
            .retain(|ticket, _| !snapshot.observed(&ticket.repo) || snapshot.tracks(ticket));
        for observation in snapshot.tickets() {
            let issue = &observation.issue;
            if self.last_seen.get(&issue.ticket) == Some(&issue.state) {
                continue;
            }
            self.last_seen.insert(issue.ticket.clone(), issue.state);
            let version = ticket_version(snapshot.taken_at, 0);
            let event = NewEvent::new(
                Source::Puller,
                snapshot.taken_at,
                &snapshot.cause,
                TicketObserved::new(&issue.ticket, version, issue.state),
            );
            if let Err(error) = self.events.append(&event).await {
                warn!(ticket = %issue.ticket, %error, "cannot append to the event log");
            }
        }
    }
}

/// Asks a forge about one ticket at a time, until `follow_up` is spent, and leaves alone the
/// connections that are rate limited. A question left unanswered keeps the earlier answer.
struct Asking<'a, F> {
    forge: &'a F,
    managed: &'a BTreeMap<RepoRef, Managed>,
    limited: BTreeSet<Uuid>,
    started: Instant,
    follow_up: Duration,
    left: Option<TicketId>,
}

impl<F: Tickets + ChangeRequests> Asking<'_, F> {
    /// The record of a ticket no longer tracked, brought up to date; `None` once its forge no
    /// longer has it. A status is kept only with the pull request the ticket may have had: a
    /// later pass asks for both again. The time is checked before the first question alone, so
    /// that a ticket slow enough to spend it all is not the one the next pass starts with.
    async fn follow(&mut self, mut record: TicketRecord) -> Option<TicketRecord> {
        record.tracked = None;
        if self.leaves(&record.ticket) {
            return Some(record);
        }
        let unsettled = match &record.pull_request {
            Some(pull_request) => pull_request.state == PullRequestState::Open,
            None => record.status.is_none(),
        };
        let mut status = record.status;
        if !status.is_some_and(is_closed) {
            match self.forge.dependency(&record.ticket).await {
                Ok(now) => status = Some(now),
                Err(PortError::NotFound(_)) => return None,
                Err(error) => self.failed(&record.ticket, &error),
            }
        }
        if unsettled {
            match self.pull_request(&record.ticket).await {
                Some(pull_request) => record.pull_request = pull_request,
                None if record.pull_request.is_none() => return Some(record),
                None => {}
            }
        }
        record.status = status;
        Some(record)
    }

    /// The ticket's pull request, if it has one; `None` for no answer.
    async fn pull_request(&mut self, ticket: &TicketId) -> Option<Option<PullRequestRecord>> {
        if self.is_limited(ticket) {
            return None;
        }
        match self.forge.pull_request(ticket).await {
            Ok(pull_request) => Some(pull_request.as_ref().map(Into::into)),
            Err(error) => {
                self.failed(ticket, &error);
                None
            }
        }
    }

    fn leaves(&mut self, ticket: &TicketId) -> bool {
        if self.is_limited(ticket) {
            return true;
        }
        let late = self.started.elapsed() >= self.follow_up;
        if late && self.left.is_none() {
            self.left = Some(ticket.clone());
        }
        late
    }

    fn failed(&mut self, ticket: &TicketId, error: &PortError) {
        warn!(%ticket, %error, "cannot read the ticket for the web UI, its earlier record stays");
        if matches!(error, PortError::RateLimited { .. }) {
            self.limited
                .extend(self.managed.get(&ticket.repo).map(|m| m.connection));
        }
    }

    fn is_limited(&self, ticket: &TicketId) -> bool {
        self.managed
            .get(&ticket.repo)
            .is_some_and(|m| self.limited.contains(&m.connection))
    }
}

/// Leaves out of `observed` what the scheduler has no use for, so that nobody fills up a ticket
/// that is not theirs: of an account below maintainer, only fournil's marker stays, which its own
/// questions are found by, and of the changes it requests, that it did: this keeps auto-merge off.
fn trim(observed: &mut TicketObservation) {
    let issue = &observed.issue;
    observed.comments.retain_mut(|comment| {
        if comment.author.access.is_maintainer() {
            return true;
        }
        let marker = comment
            .marker()
            .filter(|marker| marker.len() <= MAX_MARKER)
            .map(str::to_owned);
        let kept = marker.is_some();
        comment.body = marker.unwrap_or_default();
        kept
    });
    let Some(pull_request) = &mut observed.pull_request else {
        return;
    };
    if pull_request.cap_change_requests() {
        warn!(ticket = %issue.ticket, max = MAX_REQUESTED_TEXT, "the requested changes hold too much text, cutting it short");
    }
}

fn text_size(observed: &TicketObservation) -> usize {
    let comments = observed.comments.iter().map(|c| c.body.len());
    observed.issue.title.len() + observed.issue.body.len() + comments.sum::<usize>()
}

fn is_closed(status: DependencyStatus) -> bool {
    matches!(
        status,
        DependencyStatus::Merged | DependencyStatus::Closed | DependencyStatus::NotPlanned
    )
}

fn has_pull_request(state: TicketState) -> bool {
    matches!(
        state,
        TicketState::Publishing
            | TicketState::Ci
            | TicketState::Review
            | TicketState::Merging
            | TicketState::AwaitingMerge
    )
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use domain::event::{EventId, EventKind};
    use domain::observation::CiRecord;
    use domain::outcome::{ReviewComment, Verdict};
    use domain::ports::event_log::MockEventLog;
    use domain::ports::forge::{
        ChangeRequest, CiFailure, CiStatus, PullRequest, PullRequestDraft, PullRequestId,
    };
    use domain::run::{CommitId, GitRemote, RunId};
    use domain::ticket::{Access, Account, Comment, Edit, IssueNumber, TicketDraft};
    use mockall::predicate::eq;

    use super::*;

    mockall::mock! {
        Forge {}

        impl Tickets for Forge {
            fn tracked_issues(&self, repo: &RepoRef) -> impl Future<Output = PortResult<Vec<Issue>>> + Send;
            fn dependency(&self, target: &TicketId) -> impl Future<Output = PortResult<DependencyStatus>> + Send;
            fn set_state(&self, ticket: &TicketId, state: TicketState) -> impl Future<Output = PortResult<()>> + Send;
            fn comment(&self, ticket: &TicketId, body: &str) -> impl Future<Output = PortResult<Comment>> + Send;
            fn comments(&self, ticket: &TicketId, since: Option<jiff::Timestamp>) -> impl Future<Output = PortResult<Vec<Comment>>> + Send;
            fn close(&self, ticket: &TicketId) -> impl Future<Output = PortResult<()>> + Send;
            fn create(&self, draft: &TicketDraft) -> impl Future<Output = PortResult<TicketId>> + Send;
        }

        impl ChangeRequests for Forge {
            fn remote(&self, repo: &RepoRef) -> impl Future<Output = PortResult<GitRemote>> + Send;
            fn pull_request(&self, ticket: &TicketId) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
            fn open_pull_request(&self, ticket: &TicketId, draft: &PullRequestDraft) -> impl Future<Output = PortResult<PullRequest>> + Send;
            fn ci_failures(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<Vec<CiFailure>>> + Send;
            fn rerun_ci(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<()>> + Send;
            fn post_verdict(&self, pull_request: &PullRequestId, run: &RunId, verdict: &Verdict) -> impl Future<Output = PortResult<()>> + Send;
            fn enable_auto_merge(&self, pull_request: &PullRequestId, head: &CommitId) -> impl Future<Output = PortResult<()>> + Send;
            fn disable_auto_merge(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<bool>> + Send;
        }
    }

    fn shop() -> RepoRef {
        RepoRef::new("github.com", "acme/shop")
    }

    fn billing() -> RepoRef {
        RepoRef::new("github.com", "acme/billing")
    }

    fn auth() -> RepoRef {
        RepoRef::new("gitlab.corp.example", "platform/auth")
    }

    fn managed(repo: RepoRef, workspace: u128, connection: u128) -> Managed {
        Managed {
            repo,
            workspace: Uuid::from_u128(workspace),
            connection: Uuid::from_u128(connection),
        }
    }

    fn holding(managed: Vec<Managed>) -> MockHoldings {
        let mut holdings = MockHoldings::new();
        holdings.expect_managed().returning(move || {
            let managed = managed.clone();
            Box::pin(async move { Ok(managed) })
        });
        holdings
    }

    /// One workspace that manages the shop and the billing through one connection, and the auth
    /// through another.
    fn holdings() -> MockHoldings {
        holding(vec![
            managed(shop(), 1, 1),
            managed(billing(), 1, 1),
            managed(auth(), 1, 2),
        ])
    }

    /// Observations that leave this puller the `workspaces`.
    fn sharing(workspaces: &[u128]) -> MockObservations {
        let mine: BTreeSet<_> = workspaces.iter().copied().map(Uuid::from_u128).collect();
        let mut observations = MockObservations::new();
        observations.expect_share().returning(move || {
            let mine = mine.clone();
            Box::pin(async move { Ok(mine) })
        });
        observations
    }

    /// Observations of a puller alone, which date a pass and take it.
    fn alone() -> MockObservations {
        let mut observations = sharing(&[1, 2]);
        observations
            .expect_now()
            .returning(|| Box::pin(async { Ok(now()) }));
        observations
            .expect_publish()
            .returning(|_| Box::pin(async { Ok(()) }));
        observations
    }

    fn now() -> jiff::Timestamp {
        "2026-12-13T10:00:00Z".parse().unwrap()
    }

    fn ready_at() -> jiff::Timestamp {
        "2026-12-12T10:00:00Z".parse().unwrap()
    }

    fn ticket(repo: RepoRef, issue: u64) -> TicketId {
        TicketId {
            repo,
            issue: IssueNumber(issue),
        }
    }

    fn issue(repo: RepoRef, number: u64, state: TicketState) -> Issue {
        Issue {
            ticket: ticket(repo, number),
            title: "Add a cart".into(),
            body: String::new(),
            author: Account {
                login: "ada".into(),
                access: Access::Write,
            },
            state,
            ready_by: None,
            ready_at: Some(ready_at()),
            state_since: Some(ready_at()),
            depends_on: vec![],
            unresolved_depends_on: vec![],
            edited: None,
            profile_labels: vec![],
            labels: vec![],
        }
    }

    fn pull_request(ticket: &TicketId) -> PullRequest {
        PullRequest {
            id: PullRequestId {
                repo: ticket.repo.clone(),
                number: 100,
            },
            url: "https://github.com/acme/shop/pull/100".into(),
            head: CommitId("abc".into()),
            state: PullRequestState::Open,
            ci: CiStatus::Green,
            change_requests: vec![],
            auto_merge: false,
        }
    }

    /// Every repository holds `issues` for its own repository.
    fn forge_with(issues: Vec<Issue>) -> MockForge {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().returning(move |repo| {
            let issues: Vec<_> = issues
                .iter()
                .filter(|i| i.ticket.repo == *repo)
                .cloned()
                .collect();
            Box::pin(async move { Ok(issues) })
        });
        forge
    }

    fn quiet_log() -> MockEventLog {
        let mut events = MockEventLog::new();
        events
            .expect_append()
            .returning(|_| Box::pin(async { Ok(EventId::generate()) }));
        events
    }

    #[tokio::test]
    async fn hands_the_scheduler_a_pass_dated_before_its_first_read() {
        let mut order = mockall::Sequence::new();
        let mut observations = sharing(&[1, 2]);
        observations
            .expect_now()
            .times(1)
            .in_sequence(&mut order)
            .returning(|| Box::pin(async { Ok(now()) }));
        let mut forge = MockForge::new();
        forge
            .expect_tracked_issues()
            .times(3)
            .in_sequence(&mut order)
            .returning(|_| Box::pin(async { Ok(vec![]) }));
        observations
            .expect_publish()
            .withf(|snapshot| snapshot.taken_at == now() && snapshot.repositories.len() == 3)
            .times(1)
            .in_sequence(&mut order)
            .returning(|_| Box::pin(async { Ok(()) }));
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await;

        assert!(pass.is_some());
    }

    #[tokio::test]
    async fn asks_the_forges_nothing_when_it_cannot_date_the_pass() {
        let mut observations = sharing(&[1, 2]);
        observations
            .expect_now()
            .returning(|| Box::pin(async { Err(unavailable()) }));
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().never();
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await;

        assert!(pass.is_none());
    }

    #[tokio::test]
    async fn asks_the_forges_nothing_when_it_cannot_read_what_the_workspaces_manage() {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().never();
        let mut holdings = MockHoldings::new();
        holdings
            .expect_managed()
            .returning(|| Box::pin(async { Err(unavailable()) }));
        let mut puller = Puller::new(forge, quiet_log(), alone(), holdings);

        let pass = puller.pass().await;

        assert!(pass.is_none());
    }

    /// Two workspaces, one that manages the shop and one that manages the billing.
    fn two_workspaces() -> MockHoldings {
        holding(vec![managed(shop(), 1, 1), managed(billing(), 2, 2)])
    }

    #[tokio::test]
    async fn reads_its_share_of_the_workspaces_alone() {
        let mut observations = sharing(&[2]);
        observations
            .expect_now()
            .returning(|| Box::pin(async { Ok(now()) }));
        observations
            .expect_publish()
            .returning(|_| Box::pin(async { Ok(()) }));
        let mut forge = MockForge::new();
        forge
            .expect_tracked_issues()
            .with(eq(billing()))
            .times(1)
            .returning(|_| Box::pin(async { Ok(vec![]) }));
        let mut puller = Puller::new(forge, quiet_log(), observations, two_workspaces());

        let pass = puller.pass().await.unwrap();

        assert_eq!(pass.snapshot.repositories.len(), 1);
        assert_eq!(pass.snapshot.unreachable, []);
    }

    #[tokio::test]
    async fn asks_the_forges_nothing_when_the_other_pullers_have_every_workspace() {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().never();
        let mut puller = Puller::new(forge, quiet_log(), sharing(&[]), holdings());

        let pass = puller.pass().await;

        assert!(pass.is_none());
    }

    #[tokio::test]
    async fn logs_again_a_ticket_it_gets_back_from_another_puller() {
        let forge = forge_with(vec![issue(shop(), 1, TicketState::Queued)]);
        let mut events = MockEventLog::new();
        events
            .expect_append()
            .times(2)
            .returning(|_| Box::pin(async { Ok(EventId::generate()) }));
        let mut puller = Puller::new(forge, events, forgetful(), holdings());
        let (shop, billing) = (managed(shop(), 1, 1), managed(billing(), 1, 1));

        puller.pull(now(), std::slice::from_ref(&shop)).await;
        puller.pull(now(), &[billing]).await;
        puller.pull(now(), &[shop]).await;
    }

    /// Observations that know no ticket and keep whatever they are given.
    fn forgetful() -> MockObservations {
        let mut observations = alone();
        observations
            .expect_known()
            .returning(|_| Box::pin(async { Ok(vec![]) }));
        observations
            .expect_record()
            .returning(|_, _, _| Box::pin(async { Ok(()) }));
        observations
    }

    /// Observations that know `known`, and write down what they are given.
    fn knowing(known: Vec<TicketRecord>) -> (MockObservations, Arc<Mutex<Vec<TicketRecord>>>) {
        let kept = Arc::new(Mutex::new(Vec::new()));
        let written = Arc::clone(&kept);
        let mut observations = alone();
        observations.expect_known().returning(move |_| {
            let known = known.clone();
            Box::pin(async move { Ok(known) })
        });
        observations
            .expect_record()
            .returning(move |_, records, _| {
                *written.lock().unwrap() = records.to_vec();
                Box::pin(async { Ok(()) })
            });
        (observations, kept)
    }

    fn record(number: u64, state: Option<TicketState>) -> TicketRecord {
        let ticket = ticket(shop(), number);
        TicketRecord {
            tracked: state.map(|s| Tracked::from(&issue(shop(), number, s))),
            title: "Add a cart".into(),
            status: None,
            pull_request: Some((&pull_request(&ticket)).into()),
            ticket,
        }
    }

    fn unavailable() -> PortError {
        PortError::Transient("connection reset".into())
    }

    #[tokio::test]
    async fn reads_the_issues_of_every_managed_repository() {
        let forge = forge_with(vec![
            issue(shop(), 1, TicketState::Ready),
            issue(auth(), 3, TicketState::Queued),
        ]);
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        let repos: Vec<_> = snapshot
            .repositories
            .iter()
            .map(|r| (r.repo.clone(), r.tickets.len()))
            .collect();
        assert_eq!(repos, [(billing(), 0), (shop(), 1), (auth(), 1)]);
        assert_eq!(snapshot.taken_at, now());
        assert_eq!(snapshot.unreachable, []);
    }

    #[tokio::test]
    async fn reports_a_repository_it_cannot_read_as_unreachable_not_empty() {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().returning(|repo| {
            let failing = *repo == billing();
            Box::pin(async move {
                if failing {
                    Err(PortError::Transient("connection reset".into()))
                } else {
                    Ok(vec![])
                }
            })
        });
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        assert_eq!(snapshot.unreachable, [billing()]);
        assert!(!snapshot.observed(&billing()));
        assert!(snapshot.observed(&shop()));
    }

    #[tokio::test]
    async fn skips_the_other_repositories_of_a_rate_limited_connection() {
        let mut forge = MockForge::new();
        forge
            .expect_tracked_issues()
            .with(eq(billing()))
            .times(1)
            .returning(|_| Box::pin(async { Err(PortError::RateLimited { retry_after: None }) }));
        forge.expect_tracked_issues().with(eq(shop())).never();
        forge
            .expect_tracked_issues()
            .with(eq(auth()))
            .returning(|_| Box::pin(async { Ok(vec![]) }));
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        assert_eq!(snapshot.unreachable, [billing(), shop()]);
        assert!(snapshot.observed(&auth()));
    }

    #[tokio::test]
    async fn takes_a_tracked_dependency_as_open_without_asking_the_forge() {
        let mut dependent = issue(shop(), 1, TicketState::Blocked);
        dependent.depends_on = vec![ticket(auth(), 3)];
        let mut forge = forge_with(vec![dependent, issue(auth(), 3, TicketState::Queued)]);
        forge.expect_dependency().never();
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        let observed = snapshot.ticket(&ticket(shop(), 1)).unwrap();
        assert_eq!(
            observed.dependencies,
            [Dependency {
                ticket: ticket(auth(), 3),
                status: DependencyStatus::Open,
            }]
        );
    }

    #[tokio::test]
    async fn asks_the_forge_where_an_untracked_dependency_stands() {
        let mut dependent = issue(shop(), 1, TicketState::Blocked);
        dependent.depends_on = vec![ticket(billing(), 9)];
        let mut forge = forge_with(vec![dependent]);
        forge
            .expect_dependency()
            .with(eq(ticket(billing(), 9)))
            .returning(|_| Box::pin(async { Ok(DependencyStatus::Merged) }));
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        let observed = snapshot.ticket(&ticket(shop(), 1)).unwrap();
        assert_eq!(
            observed.dependencies,
            [Dependency {
                ticket: ticket(billing(), 9),
                status: DependencyStatus::Merged,
            }]
        );
    }

    #[tokio::test]
    async fn asks_no_forge_about_a_dependency_another_workspace_manages() {
        let mut dependent = issue(shop(), 1, TicketState::Blocked);
        dependent.depends_on = vec![ticket(auth(), 3), ticket(billing(), 9)];
        let mut forge = forge_with(vec![dependent]);
        forge.expect_dependency().never();
        let holdings = holding(vec![managed(shop(), 1, 1), managed(auth(), 2, 2)]);
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings);

        let snapshot = puller.pass().await.unwrap().snapshot;

        let observed = snapshot.ticket(&ticket(shop(), 1)).unwrap();
        let statuses: Vec<_> = observed.dependencies.iter().map(|d| d.status).collect();
        assert_eq!(statuses, [DependencyStatus::Open, DependencyStatus::Open]);
    }

    #[tokio::test]
    async fn reads_on_the_same_forge_through_a_connection_that_is_not_limited() {
        let mut forge = MockForge::new();
        forge
            .expect_tracked_issues()
            .with(eq(shop()))
            .returning(|_| Box::pin(async { Err(PortError::RateLimited { retry_after: None }) }));
        forge
            .expect_tracked_issues()
            .with(eq(billing()))
            .returning(|_| Box::pin(async { Ok(vec![]) }));
        let holdings = holding(vec![managed(shop(), 1, 1), managed(billing(), 2, 2)]);
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings);

        let snapshot = puller.pass().await.unwrap().snapshot;

        assert_eq!(snapshot.unreachable, [shop()]);
        assert!(snapshot.observed(&billing()));
    }

    #[tokio::test]
    async fn reads_at_each_pass_what_the_workspaces_manage_then() {
        let mut holdings = MockHoldings::new();
        let mut passes = vec![
            vec![managed(shop(), 1, 1), managed(auth(), 1, 2)],
            vec![managed(shop(), 1, 1)],
        ];
        holdings.expect_managed().returning(move || {
            let managed = passes.remove(0);
            Box::pin(async move { Ok(managed) })
        });
        let mut puller = Puller::new(forge_with(vec![]), quiet_log(), forgetful(), holdings);
        puller.pass().await;

        let snapshot = puller.pass().await.unwrap().snapshot;

        assert!(snapshot.observed(&shop()));
        assert!(!snapshot.observed(&auth()));
    }

    #[tokio::test]
    async fn reads_the_comments_since_ready_of_a_ticket_waiting_for_its_user_only() {
        let mut forge = forge_with(vec![
            issue(shop(), 1, TicketState::WaitingUser),
            issue(shop(), 2, TicketState::Running),
        ]);
        let reply = Comment {
            id: 5,
            author: Account {
                login: "ada".into(),
                access: Access::Write,
            },
            body: "In euros.".into(),
            created_at: now(),
        };
        let returned = reply.clone();
        forge
            .expect_comments()
            .with(eq(ticket(shop(), 1)), eq(Some(ready_at())))
            .times(1)
            .returning(move |_, _| {
                let reply = returned.clone();
                Box::pin(async move { Ok(vec![reply]) })
            });
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        let comments = [1, 2].map(|n| {
            snapshot
                .ticket(&ticket(shop(), n))
                .unwrap()
                .comments
                .clone()
        });
        assert_eq!(comments, [vec![reply], vec![]]);
    }

    fn comment(login: &str, access: Access, body: &str) -> Comment {
        Comment {
            id: 1,
            author: account(login, access),
            body: body.into(),
            created_at: now(),
        }
    }

    fn account(login: &str, access: Access) -> Account {
        Account {
            login: login.into(),
            access,
        }
    }

    fn observed(comments: Vec<Comment>, change_requests: Vec<ChangeRequest>) -> TicketObservation {
        let issue = issue(shop(), 1, TicketState::WaitingUser);
        let pull_request = PullRequest {
            change_requests,
            ..pull_request(&issue.ticket)
        };
        TicketObservation {
            issue,
            dependencies: vec![],
            comments,
            pull_request: Some(pull_request),
        }
    }

    fn change_request(access: Access, body: String) -> ChangeRequest {
        ChangeRequest {
            author: account("someone", access),
            comments: vec![ReviewComment {
                path: None,
                line: None,
                body,
            }],
            submitted_at: now(),
        }
    }

    #[test]
    fn keeps_the_answers_that_count_whatever_strangers_post() {
        let answer = comment("maintainer", Access::Triage, "In euros.");
        let flood = comment("stranger", Access::Read, &"a".repeat(MAX_TEXT));
        let mut ticket = observed(vec![flood, answer.clone()], vec![]);

        trim(&mut ticket);

        assert_eq!(ticket.comments, [answer]);
    }

    #[test]
    fn leaves_out_a_made_up_marker_that_hides_text() {
        let hidden = format!("<!-- fournil:{} -->", "a".repeat(MAX_MARKER));
        let flood = comment("stranger", Access::Read, &hidden);
        let mut ticket = observed(vec![flood], vec![]);

        trim(&mut ticket);

        assert_eq!(ticket.comments, []);
    }

    #[test]
    fn keeps_the_marker_alone_of_a_question_posted_without_access() {
        let marker = "<!-- fournil:question run=1 -->";
        let question = comment("fournil[bot]", Access::None, &format!("Which?\n{marker}"));
        let mut ticket = observed(vec![question], vec![]);

        trim(&mut ticket);

        assert_eq!(ticket.comments[0].body, marker);
    }

    #[test]
    fn keeps_only_that_a_stranger_requested_changes_beside_what_a_maintainer_wrote() {
        let flood = change_request(Access::Read, "a".repeat(MAX_REQUESTED_TEXT));
        let asked = change_request(Access::Write, "Rename it.".into());
        let mut ticket = observed(vec![], vec![flood, asked.clone()]);

        trim(&mut ticket);

        let requests = ticket.pull_request.unwrap().change_requests;
        assert_eq!(requests[0].comments, []);
        assert_eq!(requests[1], asked);
    }

    #[test]
    fn cuts_short_what_a_triager_requests_before_what_an_admin_does() {
        let long = change_request(Access::Triage, "é".repeat(MAX_REQUESTED_TEXT));
        let asked = change_request(Access::Admin, "Rename it.".into());
        let mut ticket = observed(vec![], vec![long, asked.clone()]);

        trim(&mut ticket);

        let requests = ticket.pull_request.unwrap().change_requests;
        assert_eq!(requests[1], asked);
        assert!(requests[0].comments[0].body.len() <= MAX_REQUESTED_TEXT - "Rename it.".len());
    }

    #[tokio::test]
    async fn reads_the_pull_request_of_a_ticket_past_its_author_only() {
        let states = [
            TicketState::Queued,
            TicketState::Running,
            TicketState::Publishing,
            TicketState::Ci,
            TicketState::Review,
            TicketState::Merging,
            TicketState::AwaitingMerge,
        ];
        let issues = (1..)
            .zip(states)
            .map(|(n, s)| issue(shop(), n, s))
            .collect();
        let mut forge = forge_with(issues);
        forge.expect_pull_request().times(5).returning(|ticket| {
            let pr = pull_request(ticket);
            Box::pin(async move { Ok(Some(pr)) })
        });
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        let with_pull_request: Vec<_> = snapshot
            .tickets()
            .map(|t| t.pull_request.is_some())
            .collect();
        assert_eq!(
            with_pull_request,
            [false, false, true, true, true, true, true]
        );
    }

    #[tokio::test]
    async fn leaves_a_ticket_it_cannot_read_in_full_unreadable() {
        let mut forge = forge_with(vec![
            issue(shop(), 1, TicketState::Ci),
            issue(shop(), 2, TicketState::Ready),
        ]);
        forge
            .expect_pull_request()
            .returning(|_| Box::pin(async { Err(unavailable()) }));
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        let repo = snapshot.repository(&shop()).unwrap();
        assert_eq!(repo.unreadable, [ticket(shop(), 1)]);
        assert!(snapshot.tracks(&ticket(shop(), 1)));
        assert!(snapshot.ticket(&ticket(shop(), 2)).is_some());
    }

    #[tokio::test]
    async fn leaves_a_ticket_holding_too_much_text_unreadable() {
        let mut flooded = issue(shop(), 1, TicketState::Ready);
        flooded.body = "a".repeat(MAX_TEXT);
        let forge = forge_with(vec![flooded, issue(shop(), 2, TicketState::Ready)]);
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        let repo = snapshot.repository(&shop()).unwrap();
        assert_eq!(repo.unreadable, [ticket(shop(), 1)]);
        assert!(snapshot.ticket(&ticket(shop(), 2)).is_some());
    }

    #[tokio::test]
    async fn reports_an_edited_ticket_whatever_the_edit_put_in_it() {
        let mut edited = issue(shop(), 1, TicketState::Ready);
        edited.edited = Some(Edit {
            by: None,
            at: ready_at(),
        });
        edited.body = "a".repeat(MAX_TEXT);
        edited.depends_on = vec![ticket(shop(), 999_999)];
        let mut forge = forge_with(vec![edited]);
        forge.expect_dependency().never();
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let snapshot = puller.pass().await.unwrap().snapshot;

        let observed = snapshot.ticket(&ticket(shop(), 1)).unwrap();
        assert!(observed.issue.edited.is_some());
        assert_eq!(observed.issue.body, "");
    }

    #[tokio::test]
    async fn logs_a_ticket_once_per_state_it_is_seen_in() {
        let mut events = MockEventLog::new();
        events
            .expect_append()
            .withf(|e| {
                e.source == Source::Puller
                    && e.kind
                        == EventKind::from(TicketObserved::new(
                            &ticket(shop(), 1),
                            ticket_version(now(), 0),
                            TicketState::Ready,
                        ))
            })
            .times(1)
            .returning(|_| Box::pin(async { Ok(EventId::generate()) }));
        let forge = forge_with(vec![issue(shop(), 1, TicketState::Ready)]);
        let mut puller = Puller::new(forge, events, forgetful(), holdings());
        puller.pass().await;

        let snapshot = puller.pass().await.unwrap().snapshot;

        assert!(snapshot.tracks(&ticket(shop(), 1)));
    }

    #[tokio::test]
    async fn keeps_each_tracked_ticket_with_its_pull_request() {
        let mut forge = forge_with(vec![issue(shop(), 1, TicketState::Ci)]);
        forge.expect_pull_request().times(1).returning(|ticket| {
            let pr = pull_request(ticket);
            Box::pin(async move { Ok(Some(pr)) })
        });
        let (observations, kept) = knowing(vec![]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        assert_eq!(*kept.lock().unwrap(), [record(1, Some(TicketState::Ci))]);
    }

    #[tokio::test]
    async fn asks_where_a_ticket_no_longer_tracked_stands_and_keeps_its_title() {
        let mut forge = forge_with(vec![]);
        forge
            .expect_dependency()
            .times(1)
            .returning(|_| Box::pin(async { Ok(DependencyStatus::Merged) }));
        forge.expect_pull_request().times(1).returning(|ticket| {
            let mut pr = pull_request(ticket);
            pr.state = PullRequestState::Merged;
            Box::pin(async move { Ok(Some(pr)) })
        });
        let (observations, kept) = knowing(vec![record(1, Some(TicketState::Merging))]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        let kept = kept.lock().unwrap();
        assert_eq!(kept[0].title, "Add a cart");
        assert_eq!(kept[0].tracked, None);
        assert_eq!(kept[0].status, Some(DependencyStatus::Merged));
        assert_eq!(
            kept[0].pull_request.as_ref().map(|pr| pr.state),
            Some(PullRequestState::Merged)
        );
    }

    #[tokio::test]
    async fn follows_the_pull_request_of_a_ticket_handed_to_a_person() {
        let mut forge = forge_with(vec![issue(shop(), 1, TicketState::NeedsHuman)]);
        forge.expect_pull_request().times(1).returning(|ticket| {
            let mut pr = pull_request(ticket);
            pr.ci = CiStatus::Red;
            Box::pin(async move { Ok(Some(pr)) })
        });
        let (observations, kept) = knowing(vec![record(1, Some(TicketState::Ci))]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        let kept = kept.lock().unwrap();
        assert_eq!(
            kept[0].pull_request.as_ref().map(|pr| pr.ci),
            Some(CiRecord::Red)
        );
    }

    #[tokio::test]
    async fn leaves_the_record_of_a_ticket_in_a_repository_it_cannot_read() {
        let mut forge = MockForge::new();
        forge
            .expect_tracked_issues()
            .returning(|_| Box::pin(async { Err(unavailable()) }));
        forge.expect_dependency().never();
        forge.expect_pull_request().never();
        let (observations, kept) = knowing(vec![record(1, Some(TicketState::Ci))]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        assert_eq!(*kept.lock().unwrap(), []);
    }

    #[tokio::test]
    async fn stops_asking_a_forge_that_rate_limits_and_keeps_what_it_said() {
        let mut forge = forge_with(vec![]);
        forge
            .expect_dependency()
            .times(1)
            .returning(|_| Box::pin(async { Err(PortError::RateLimited { retry_after: None }) }));
        forge.expect_pull_request().never();
        let (observations, kept) = knowing(vec![record(1, None), record(2, None)]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        assert_eq!(*kept.lock().unwrap(), [record(1, None), record(2, None)]);
    }

    #[tokio::test]
    async fn follows_a_ticket_beside_a_repository_it_cannot_read() {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().returning(|repo| {
            let read = if *repo == billing() {
                Err(PortError::NotFound("acme/billing".into()))
            } else {
                Ok(vec![])
            };
            Box::pin(async move { read })
        });
        forge
            .expect_dependency()
            .times(1)
            .returning(|_| Box::pin(async { Ok(DependencyStatus::Closed) }));
        forge
            .expect_pull_request()
            .returning(|_| Box::pin(async { Ok(None) }));
        let mut settled = record(1, Some(TicketState::Running));
        settled.pull_request = None;
        let (observations, kept) = knowing(vec![settled]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        assert_eq!(
            kept.lock().unwrap()[0].status,
            Some(DependencyStatus::Closed)
        );
    }

    #[tokio::test]
    async fn removes_a_ticket_its_forge_no_longer_has() {
        let mut forge = forge_with(vec![]);
        forge
            .expect_dependency()
            .returning(|_| Box::pin(async { Err(PortError::NotFound("acme/shop#1".into())) }));
        let mut observations = alone();
        observations
            .expect_known()
            .returning(|_| Box::pin(async { Ok(vec![record(1, None)]) }));
        observations
            .expect_record()
            .withf(|_, records, gone| records.is_empty() && *gone == [ticket(shop(), 1)])
            .times(1)
            .returning(|_, _, _| Box::pin(async { Ok(()) }));
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;
    }

    #[tokio::test]
    async fn keeps_the_earlier_answers_once_the_time_to_ask_is_spent() {
        let mut forge = forge_with(vec![]);
        forge.expect_dependency().never();
        forge.expect_pull_request().never();
        let (observations, kept) = knowing(vec![record(1, None)]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());
        puller.follow_up = Duration::ZERO;

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        assert_eq!(*kept.lock().unwrap(), [record(1, None)]);
    }

    #[tokio::test]
    async fn asks_again_for_the_pull_request_it_got_no_answer_on() {
        let mut forge = forge_with(vec![]);
        forge
            .expect_dependency()
            .returning(|_| Box::pin(async { Ok(DependencyStatus::Merged) }));
        forge
            .expect_pull_request()
            .returning(|_| Box::pin(async { Err(unavailable()) }));
        let mut unanswered = record(1, None);
        unanswered.pull_request = None;
        let (observations, kept) = knowing(vec![unanswered.clone()]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        assert_eq!(*kept.lock().unwrap(), [unanswered]);
    }

    #[tokio::test]
    async fn starts_with_the_tickets_the_last_pass_had_no_time_for() {
        let mut forge = forge_with(vec![]);
        forge
            .expect_dependency()
            .with(eq(ticket(shop(), 2)))
            .times(1)
            .returning(|_| Box::pin(async { Err(PortError::RateLimited { retry_after: None }) }));
        let (observations, _) = knowing(vec![record(1, None), record(2, None)]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());
        puller.left = Some(ticket(shop(), 2));

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;
    }

    #[tokio::test]
    async fn remembers_the_first_ticket_it_had_no_time_for() {
        let (observations, _) = knowing(vec![record(1, None), record(2, None)]);
        let mut puller = Puller::new(forge_with(vec![]), quiet_log(), observations, holdings());
        puller.follow_up = Duration::ZERO;

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        assert_eq!(puller.left, Some(ticket(shop(), 1)));
    }

    #[tokio::test]
    async fn moves_past_a_ticket_that_spends_all_the_time() {
        let mut forge = forge_with(vec![]);
        forge.expect_dependency().times(1).returning(|_| {
            std::thread::sleep(Duration::from_millis(600));
            Box::pin(async { Ok(DependencyStatus::Open) })
        });
        forge
            .expect_pull_request()
            .times(1)
            .returning(|_| Box::pin(async { Ok(None) }));
        let (observations, _) = knowing(vec![record(1, None), record(2, None)]);
        let mut puller = Puller::new(forge, quiet_log(), observations, holdings());
        puller.follow_up = Duration::from_millis(500);

        let pass = puller.pass().await.unwrap();
        puller.keep(&pass).await;

        assert_eq!(puller.left, Some(ticket(shop(), 2)));
    }

    /// A forge whose billing never answers.
    fn forge_with_one_repository_hanging() -> MockForge {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().returning(|repo| {
            let hangs = *repo == billing();
            Box::pin(async move {
                if hangs {
                    std::future::pending::<()>().await;
                }
                Ok(vec![])
            })
        });
        forge
    }

    #[tokio::test(start_paused = true)]
    async fn leaves_a_connection_whose_forge_hangs_and_reads_the_others() {
        let forge = forge_with_one_repository_hanging();
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings());
        let started = tokio::time::Instant::now();

        let snapshot = puller.pass().await.unwrap().snapshot;

        assert_eq!(started.elapsed(), CONNECTION_TIME);
        assert_eq!(snapshot.unreachable, [billing(), shop()]);
        assert!(snapshot.observed(&auth()));
    }

    /// What each of four passes read, once `puller` had two to find out what is slow.
    async fn read_in_four<T>(
        mut puller: Puller<MockForge, MockEventLog, MockObservations, MockHoldings>,
        read: impl Fn(&Snapshot) -> T,
    ) -> Vec<T> {
        puller.pass().await;
        puller.pass().await;
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(read(&puller.pass().await.unwrap().snapshot));
        }
        seen
    }

    #[tokio::test(start_paused = true)]
    async fn reads_the_repositories_beside_one_that_never_answers() {
        let forge = forge_with_one_repository_hanging();
        let puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let read = read_in_four(puller, |s| s.observed(&shop())).await;

        assert_eq!(read, [true; 4]);
    }

    #[tokio::test(start_paused = true)]
    async fn reads_every_repository_when_they_take_more_than_a_pass_together() {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().returning(|repo| {
            let takes = if *repo == billing() { 21 } else { 5 };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(takes)).await;
                Ok(vec![])
            })
        });
        let repos = [shop(), billing(), auth()];
        let holdings = holding(repos.clone().map(|repo| managed(repo, 1, 1)).into());
        let puller = Puller::new(forge, quiet_log(), forgetful(), holdings);

        let read = read_in_four(puller, |s| repos.clone().map(|repo| s.observed(&repo))).await;

        for place in 0..3 {
            assert!(read.iter().any(|read| read[place]), "{read:?}");
        }
    }

    #[test]
    fn gives_what_was_slow_its_turn_again_in_the_end() {
        let mut rotation = Rotation::default();
        rotation.missed(&1, true);

        let firsts: Vec<_> = (0..=SLOW_PASSES)
            .map(|_| {
                let mut items = [1, 2];
                rotation.arrange(&mut items, |item| item);
                rotation.missed(&1, false);
                items[0]
            })
            .collect();

        assert_eq!(firsts.iter().position(|first| *first == 1), Some(20));
    }

    #[tokio::test(start_paused = true)]
    async fn reads_the_tickets_beside_one_that_takes_all_the_time() {
        let mut forge = forge_with(vec![
            issue(shop(), 1, TicketState::WaitingUser),
            issue(shop(), 2, TicketState::Ready),
            issue(shop(), 3, TicketState::Ready),
        ]);
        forge.expect_comments().returning(|_, _| {
            Box::pin(async {
                std::future::pending::<()>().await;
                Ok(vec![])
            })
        });
        let puller = Puller::new(forge, quiet_log(), forgetful(), holdings());

        let read = read_in_four(puller, |s| s.tickets().count()).await;

        assert_eq!(read, [2; 4]);
    }

    #[tokio::test(start_paused = true)]
    async fn reads_the_tickets_beside_three_repositories_that_fail() {
        let healthy = RepoRef::new("github.com", "acme/z");
        let mut forge = MockForge::new();
        let answering = healthy.clone();
        forge.expect_tracked_issues().returning(move |repo| {
            let answer = if *repo == answering {
                Ok(vec![issue(repo.clone(), 9, TicketState::Ready)])
            } else {
                Err(unavailable())
            };
            Box::pin(async move { answer })
        });
        let failing = ["acme/a", "acme/b", "acme/c"].map(|path| RepoRef::new("github.com", path));
        let repos = failing.into_iter().chain([healthy]);
        let holdings = holding(repos.map(|repo| managed(repo, 1, 1)).collect());
        let puller = Puller::new(forge, quiet_log(), forgetful(), holdings);

        let read = read_in_four(puller, |s| s.tickets().count()).await;

        assert_eq!(read, [1; 4]);
    }

    #[tokio::test(start_paused = true)]
    async fn gets_to_every_repository_of_a_connection_with_more_than_a_pass_reads() {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().returning(|repo| {
            let issues = vec![issue(repo.clone(), 9, TicketState::Ready)];
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                Ok(issues)
            })
        });
        let repos =
            (0..100).map(|n| managed(RepoRef::new("github.com", &format!("acme/r{n}")), 1, 1));
        let holdings = holding(repos.collect());
        let puller = Puller::new(forge, quiet_log(), forgetful(), holdings);

        let read = read_in_four(puller, |s| {
            s.tickets()
                .map(|t| t.issue.ticket.clone())
                .collect::<BTreeSet<_>>()
        })
        .await;

        assert_eq!(
            read.into_iter().flatten().collect::<BTreeSet<_>>().len(),
            100
        );
    }

    #[tokio::test]
    async fn leaves_a_connection_after_three_failures_in_a_row() {
        let mut forge = MockForge::new();
        forge
            .expect_tracked_issues()
            .times(3)
            .returning(|_| Box::pin(async { Err(unavailable()) }));
        let repos =
            (0..5).map(|n| managed(RepoRef::new("github.com", &format!("acme/r{n}")), 1, 1));
        let holdings = holding(repos.collect());
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), holdings);

        let snapshot = puller.pass().await.unwrap().snapshot;

        assert_eq!(snapshot.unreachable.len(), 5);
    }
}
