//! Reads the forge and turns what it finds into observations.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::{Duration, Instant};

use domain::config::{OperatorConfig, RepositoryConfig};
use domain::event::{Cause, NewEvent, Source, TicketObserved, ticket_version};
use domain::observation::{
    Dependency, PullRequestRecord, RepositoryObservation, Snapshot, TicketObservation,
    TicketRecord, Tracked,
};
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, PullRequestState, Tickets};
use domain::ports::{PortError, PortResult};
use domain::repo::{ForgeId, RepoRef};
use domain::ticket::{DependencyStatus, Issue, TicketId, TicketState};
use tracing::{debug, warn};

/// How long the questions only the web UI needs answered may take in a pass, beyond the one
/// under way: the next pass starts with those left, so that none waits for ever.
const FOLLOW_UP: Duration = Duration::from_secs(10);

/// The most text a ticket may hold, its body and the answers to its questions together: far more
/// than people write, and little enough that no ticket fills the memory or the database.
const MAX_TEXT: usize = 4 * 1024 * 1024;

/// Longer than any marker fournil writes: past it, a stranger hides text in a made-up one.
const MAX_MARKER: usize = 256;

/// The most text the changes requested on a pull request may hold together.
const MAX_REVIEW: usize = 1024 * 1024;

/// Where the puller keeps what it read, for the scheduler and the web UI.
#[cfg_attr(test, mockall::automock)]
pub trait Observations: Send + Sync {
    /// The time on the clock the scheduler compares a pass with.
    fn now(&self) -> impl Future<Output = PortResult<jiff::Timestamp>> + Send;

    /// Hands `snapshot` to the scheduler, in place of the earlier one.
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

/// Reads every managed repository of every project, and never decides anything.
pub struct Puller<F, L, O> {
    forge: F,
    events: L,
    observations: O,
    repositories: Vec<RepoRef>,
    follow_up: Duration,
    /// The first ticket the last pass had no time to ask about.
    left: Option<TicketId>,
    last_seen: BTreeMap<TicketId, TicketState>,
}

/// What one pass read: the scheduler's snapshot, and what [`Puller::keep`] needs beside it.
#[derive(Debug)]
pub struct Pass {
    pub snapshot: Snapshot,
    /// Every tracked issue read, those left out of the snapshot as unreadable included.
    issues: Vec<(TicketId, String, Tracked)>,
    rate_limited: BTreeSet<ForgeId>,
}

struct RepositoryRead {
    repo: RepoRef,
    issues: Vec<Issue>,
}

impl<F: Tickets + ChangeRequests, L: EventLog, O: Observations> Puller<F, L, O> {
    #[must_use]
    pub fn new(forge: F, events: L, observations: O, config: &OperatorConfig) -> Self {
        let repositories = config
            .projects
            .iter()
            .flat_map(|p| &p.repositories)
            .map(RepositoryConfig::repo)
            .collect();
        Self {
            forge,
            events,
            observations,
            repositories,
            follow_up: FOLLOW_UP,
            left: None,
            last_seen: BTreeMap::new(),
        }
    }

    /// One pass over the forges, handed to the scheduler. `None` when the database could not
    /// date it or take it: the scheduler waits for the next one.
    pub async fn pass(&mut self) -> Option<Pass> {
        // Before the first read: the scheduler leaves out a pass that may have read a ticket
        // before it wrote to it.
        let now = match self.observations.now().await {
            Ok(now) => now,
            Err(error) => {
                warn!(%error, "cannot date the pass, skipping it");
                return None;
            }
        };
        let pass = self.pull(now).await;
        if let Err(error) = self.observations.publish(&pass.snapshot).await {
            warn!(%error, "cannot hand the pass to the scheduler, which waits for the next");
            return None;
        }
        Some(pass)
    }

    /// One pass over the forges. A repository or a ticket that cannot be read is reported as
    /// such, never as gone.
    async fn pull(&mut self, now: jiff::Timestamp) -> Pass {
        let (read, unreachable, rate_limited) = self.read_repositories().await;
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

        let mut repositories = Vec::with_capacity(read.len());
        for RepositoryRead { repo, issues } in read {
            let mut tickets = Vec::with_capacity(issues.len());
            let mut unreadable = Vec::new();
            for issue in issues {
                let ticket = issue.ticket.clone();
                match self.observe(issue, &tracked).await {
                    Ok(observation) if text_size(&observation) > MAX_TEXT => {
                        warn!(%ticket, max = MAX_TEXT, "the ticket holds too much text, it waits until some is removed");
                        unreadable.push(ticket);
                    }
                    Ok(observation) => tickets.push(observation),
                    Err(error) => {
                        warn!(%ticket, %error, "cannot read the ticket, it waits for the next pass");
                        unreadable.push(ticket);
                    }
                }
            }
            repositories.push(RepositoryObservation {
                repo,
                tickets,
                unreadable,
            });
        }

        let snapshot = Snapshot {
            taken_at: now,
            cause: Cause::start(),
            repositories,
            unreachable,
        };
        self.record(&snapshot).await;
        Pass {
            snapshot,
            issues,
            rate_limited,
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
            rate_limited,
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
            limited: rate_limited.clone(),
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

    async fn read_repositories(&self) -> (Vec<RepositoryRead>, Vec<RepoRef>, BTreeSet<ForgeId>) {
        let mut read = Vec::with_capacity(self.repositories.len());
        let mut unreachable = Vec::new();
        let mut rate_limited = BTreeSet::new();
        for repo in &self.repositories {
            if rate_limited.contains(&repo.forge) {
                debug!(%repo, "skipped, its forge is rate limiting");
                unreachable.push(repo.clone());
                continue;
            }
            match self.forge.tracked_issues(repo).await {
                Ok(issues) => {
                    debug!(%repo, issues = issues.len(), "read");
                    read.push(RepositoryRead {
                        repo: repo.clone(),
                        issues,
                    });
                }
                Err(error) => {
                    warn!(%repo, %error, "cannot read the repository");
                    if matches!(error, PortError::RateLimited { .. }) {
                        rate_limited.insert(repo.forge.clone());
                    }
                    unreachable.push(repo.clone());
                }
            }
        }
        (read, unreachable, rate_limited)
    }

    async fn observe(
        &self,
        issue: Issue,
        tracked: &BTreeSet<TicketId>,
    ) -> Result<TicketObservation, PortError> {
        let mut dependencies = Vec::with_capacity(issue.depends_on.len());
        for target in &issue.depends_on {
            dependencies.push(self.dependency(target, tracked).await?);
        }
        let comments = if issue.state == TicketState::WaitingUser {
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

    /// A tracked dependency is open by definition.
    async fn dependency(
        &self,
        target: &TicketId,
        tracked: &BTreeSet<TicketId>,
    ) -> Result<Dependency, PortError> {
        if tracked.contains(target) {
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

/// Asks a forge about one ticket at a time, until `follow_up` is spent, and leaves alone those
/// that rate-limit. A question left unanswered keeps the earlier answer.
struct Asking<'a, F> {
    forge: &'a F,
    limited: BTreeSet<ForgeId>,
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
        if self.limited.contains(&ticket.repo.forge) {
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
        if self.limited.contains(&ticket.repo.forge) {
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
            self.limited.insert(ticket.repo.forge.clone());
        }
    }
}

/// Leaves out of `observed` what the scheduler has no use for, so that nobody fills up a ticket
/// that is not theirs: of an account whose answers do not count, only fournil's marker stays,
/// which its own questions are found by. Requested changes are cut short, a maintainer's last,
/// and never left out: that they were requested counts by itself.
fn trim(observed: &mut TicketObservation) {
    let issue = &observed.issue;
    observed.comments.retain_mut(|comment| {
        if issue.takes_answers_of(&comment.author) {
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
    let mut requests: Vec<_> = pull_request.change_requests.iter_mut().collect();
    requests.sort_by_key(|request| Reverse(request.author.access));
    let mut left = MAX_REVIEW;
    let mut cut = false;
    for comment in requests.into_iter().flat_map(|r| &mut r.comments) {
        let end = comment.body.floor_char_boundary(left);
        cut |= end < comment.body.len();
        comment.body.truncate(end);
        left -= end;
    }
    if cut {
        warn!(ticket = %issue.ticket, max = MAX_REVIEW, "the requested changes hold too much text, cutting it short");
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
    use domain::ticket::{Access, Account, Comment, IssueNumber, TicketDraft};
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
        RepoRef::new("github", "acme/shop")
    }

    fn billing() -> RepoRef {
        RepoRef::new("github", "acme/billing")
    }

    fn auth() -> RepoRef {
        RepoRef::new("corp", "platform/auth")
    }

    fn config() -> OperatorConfig {
        serde_json::from_value(serde_json::json!({
            "forges": {
                "github": {"kind": "github", "app_id": 1, "private_key_file": "/k.pem"},
                "corp": {"kind": "gitlab", "url": "https://gitlab.corp.example", "token_file": "/t"},
            },
            "projects": [{
                "name": "shop",
                "repositories": [
                    {"forge": "github", "path": "acme/shop"},
                    {"forge": "github", "path": "acme/billing"},
                    {"forge": "corp", "path": "platform/auth"},
                ],
            }],
            "state_dir": "/var/lib/fournil",
            "database": {"url": "postgres://fournil@localhost/fournil"},
        }))
        .unwrap()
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
            profile_labels: vec![],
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
        let mut observations = MockObservations::new();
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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pass().await;

        assert!(pass.is_some());
    }

    #[tokio::test]
    async fn asks_the_forges_nothing_when_it_cannot_date_the_pass() {
        let mut observations = MockObservations::new();
        observations
            .expect_now()
            .returning(|| Box::pin(async { Err(unavailable()) }));
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().never();
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pass().await;

        assert!(pass.is_none());
    }

    /// Observations that know no ticket and keep whatever they are given.
    fn forgetful() -> MockObservations {
        let mut observations = MockObservations::new();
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
        let mut observations = MockObservations::new();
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
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), &config());

        let snapshot = puller.pull(now()).await.snapshot;

        let repos: Vec<_> = snapshot
            .repositories
            .iter()
            .map(|r| (r.repo.clone(), r.tickets.len()))
            .collect();
        assert_eq!(repos, [(shop(), 1), (billing(), 0), (auth(), 1)]);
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
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), &config());

        let snapshot = puller.pull(now()).await.snapshot;

        assert_eq!(snapshot.unreachable, [billing()]);
        assert!(!snapshot.observed(&billing()));
        assert!(snapshot.observed(&shop()));
    }

    #[tokio::test]
    async fn skips_the_other_repositories_of_a_forge_that_rate_limits() {
        let mut forge = MockForge::new();
        forge
            .expect_tracked_issues()
            .with(eq(shop()))
            .times(1)
            .returning(|_| Box::pin(async { Err(PortError::RateLimited { retry_after: None }) }));
        forge.expect_tracked_issues().with(eq(billing())).never();
        forge
            .expect_tracked_issues()
            .with(eq(auth()))
            .returning(|_| Box::pin(async { Ok(vec![]) }));
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), &config());

        let snapshot = puller.pull(now()).await.snapshot;

        assert_eq!(snapshot.unreachable, [shop(), billing()]);
        assert!(snapshot.observed(&auth()));
    }

    #[tokio::test]
    async fn takes_a_tracked_dependency_as_open_without_asking_the_forge() {
        let mut dependent = issue(shop(), 1, TicketState::Blocked);
        dependent.depends_on = vec![ticket(auth(), 3)];
        let mut forge = forge_with(vec![dependent, issue(auth(), 3, TicketState::Queued)]);
        forge.expect_dependency().never();
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), &config());

        let snapshot = puller.pull(now()).await.snapshot;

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
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), &config());

        let snapshot = puller.pull(now()).await.snapshot;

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
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), &config());

        let snapshot = puller.pull(now()).await.snapshot;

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
    fn cuts_short_what_a_stranger_requests_before_what_a_maintainer_does() {
        let flood = change_request(Access::Read, "é".repeat(MAX_REVIEW));
        let asked = change_request(Access::Write, "Rename it.".into());
        let mut ticket = observed(vec![], vec![flood, asked.clone()]);

        trim(&mut ticket);

        let requests = ticket.pull_request.unwrap().change_requests;
        assert_eq!(requests[1], asked);
        assert!(requests[0].comments[0].body.len() <= MAX_REVIEW - "Rename it.".len());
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
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), &config());

        let snapshot = puller.pull(now()).await.snapshot;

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
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), &config());

        let snapshot = puller.pull(now()).await.snapshot;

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
        let mut puller = Puller::new(forge, quiet_log(), forgetful(), &config());

        let snapshot = puller.pull(now()).await.snapshot;

        let repo = snapshot.repository(&shop()).unwrap();
        assert_eq!(repo.unreadable, [ticket(shop(), 1)]);
        assert!(snapshot.ticket(&ticket(shop(), 2)).is_some());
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
        let mut puller = Puller::new(forge, events, forgetful(), &config());
        puller.pull(now()).await;

        let snapshot = puller.pull(now()).await.snapshot;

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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pull(now()).await;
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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pull(now()).await;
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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pull(now()).await;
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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pull(now()).await;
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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pull(now()).await;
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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pull(now()).await;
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
        let mut observations = MockObservations::new();
        observations
            .expect_known()
            .returning(|_| Box::pin(async { Ok(vec![record(1, None)]) }));
        observations
            .expect_record()
            .withf(|_, records, gone| records.is_empty() && *gone == [ticket(shop(), 1)])
            .times(1)
            .returning(|_, _, _| Box::pin(async { Ok(()) }));
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pull(now()).await;
        puller.keep(&pass).await;
    }

    #[tokio::test]
    async fn keeps_the_earlier_answers_once_the_time_to_ask_is_spent() {
        let mut forge = forge_with(vec![]);
        forge.expect_dependency().never();
        forge.expect_pull_request().never();
        let (observations, kept) = knowing(vec![record(1, None)]);
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());
        puller.follow_up = Duration::ZERO;

        let pass = puller.pull(now()).await;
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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());

        let pass = puller.pull(now()).await;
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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());
        puller.left = Some(ticket(shop(), 2));

        let pass = puller.pull(now()).await;
        puller.keep(&pass).await;
    }

    #[tokio::test]
    async fn remembers_the_first_ticket_it_had_no_time_for() {
        let (observations, _) = knowing(vec![record(1, None), record(2, None)]);
        let mut puller = Puller::new(forge_with(vec![]), quiet_log(), observations, &config());
        puller.follow_up = Duration::ZERO;

        let pass = puller.pull(now()).await;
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
        let mut puller = Puller::new(forge, quiet_log(), observations, &config());
        puller.follow_up = Duration::from_millis(500);

        let pass = puller.pull(now()).await;
        puller.keep(&pass).await;

        assert_eq!(puller.left, Some(ticket(shop(), 2)));
    }
}
