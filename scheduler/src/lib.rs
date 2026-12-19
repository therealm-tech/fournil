//! Drives each ticket through its lifecycle, within each repository's concurrency limit.

mod comments;
mod gates;
mod history;
pub mod ports;
mod states;
mod trust;
mod workspace;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use domain::budget::{Amount, Unit};
use domain::config::{Budgets, OperatorConfig, ProjectConfig, RepositoryConfig};
use domain::event::{
    DailyBudgetExceeded, EventKind, MilestoneBudgetExceeded, NewEvent, RunEnded, Source, Spending,
    TicketMoved, ticket_version,
};
use domain::lifecycle::{InvalidTransition, Next, Trigger};
use domain::observation::{Snapshot, TicketObservation};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, Repositories, Tickets};
use domain::ports::runner::Runner;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{Manifest, MirrorSpec, RunId};
use domain::ticket::{TicketId, TicketState};
use tracing::{debug, info, warn};

use crate::history::RunStatus;
use crate::ports::{Publisher, ReleaseCircuit, Reviewer};

/// Everything the scheduler reads and acts through.
pub struct Ports<F, R, A, L, P, V, C> {
    pub forge: F,
    pub runner: R,
    pub artifacts: A,
    pub events: L,
    pub publisher: P,
    pub reviewer: V,
    pub releases: C,
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Port(#[from] PortError),
    #[error(transparent)]
    Lifecycle(#[from] InvalidTransition),
}

/// What the scheduler remembers between ticks. Losing it in a restart only repeats a
/// notification or a review: the forges and the artifact store hold the state.
#[derive(Debug, Default)]
struct Memory {
    /// When the scheduler last moved each ticket, and to which state.
    entered: BTreeMap<TicketId, (TicketState, jiff::Timestamp)>,
    blocked_since: BTreeMap<TicketId, jiff::Timestamp>,
    reported_stuck: BTreeSet<TicketId>,
    reported_ineligible: BTreeSet<TicketId>,
    /// The caps already reported, by the subject of their event, so each is reported once.
    reported_caps: BTreeSet<String>,
    /// The reviewer runs whose verdict is on the pull request already.
    posted_verdicts: BTreeSet<RunId>,
    /// The runs whose end is in the event log already, by ticket.
    reported_ends: BTreeMap<TicketId, BTreeSet<RunId>>,
    /// How many times each ticket moved in the current tick, which its version counts.
    moves: BTreeMap<TicketId, i64>,
}

/// What one tick knows beyond the snapshot, and what it has already spent.
struct Tick<'s> {
    snapshot: &'s Snapshot,
    now: jiff::Timestamp,
    active: BTreeSet<RunId>,
    /// What the day spent, and the runs started in this tick may spend, `None` without a
    /// daily cap.
    daily_spent: Option<Amount>,
    milestone_spent: BTreeMap<(RepoRef, String), Amount>,
    /// The tickets of each repository in `running`, which the concurrency limit counts.
    running: BTreeMap<RepoRef, u32>,
    projects: BTreeMap<String, Vec<MirrorSpec>>,
}

/// Why a run cannot start now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoBudget {
    /// The ticket's own budget is spent, or its unit cannot count what the ticket spent: the
    /// ticket needs a human.
    Ticket,
    /// A daily or per-milestone cap is reached: the ticket waits.
    Capped,
}

/// The scheduler: exactly one is active at a time.
pub struct Scheduler<F, R, A, L, P, V, C> {
    ports: Ports<F, R, A, L, P, V, C>,
    config: OperatorConfig,
    memory: Memory,
}

impl<F, R, A, L, P, V, C> Scheduler<F, R, A, L, P, V, C>
where
    F: Tickets + ChangeRequests + Repositories,
    R: Runner,
    A: ArtifactStore,
    L: EventLog,
    P: Publisher,
    V: Reviewer,
    C: ReleaseCircuit,
{
    #[must_use]
    pub fn new(ports: Ports<F, R, A, L, P, V, C>, config: OperatorConfig) -> Self {
        Self {
            ports,
            config,
            memory: Memory::default(),
        }
    }

    /// The budgets the next ticks count with, read again before each: an attempt starts
    /// under the budget current when it starts, and counts what the ticket already spent.
    pub fn use_budgets(&mut self, budgets: Budgets) {
        if budgets != self.config.budgets {
            info!(unit = %budgets.unit, per_ticket = %budgets.per_ticket, "budgets changed");
            self.config.budgets = budgets;
        }
    }

    /// Takes the next step of every ticket the snapshot shows, then of every repository's
    /// releases. Each step is read again from the forges and the artifact store, so a restart
    /// resumes where the last instance stopped: a run still alive is waited on, a run that
    /// died with it is resumed, and a publication is done again.
    pub async fn tick(&mut self, snapshot: &Snapshot) {
        self.memory.moves.clear();
        let active = match self.ports.runner.list_active().await {
            Ok(active) => active.into_iter().collect(),
            Err(error) => {
                warn!(%error, "cannot list the active runs, skipping this tick");
                return;
            }
        };
        let mut tick = Tick {
            snapshot,
            now: snapshot.taken_at,
            active,
            daily_spent: None,
            milestone_spent: BTreeMap::new(),
            running: BTreeMap::new(),
            projects: BTreeMap::new(),
        };
        if let Err(error) = self.load_daily_cap(&mut tick).await {
            warn!(%error, "cannot add up today's spending, skipping this tick");
            return;
        }
        self.cancel_untracked(&tick).await;

        let mut tickets: Vec<_> = snapshot.tickets().filter(|t| self.eligible(t)).collect();
        tickets.sort_by(|a, b| a.issue.ticket.cmp(&b.issue.ticket));
        for ticket in &tickets {
            if ticket.issue.state == TicketState::Running {
                *tick
                    .running
                    .entry(ticket.issue.ticket.repo.clone())
                    .or_default() += 1;
            }
        }
        for ticket in tickets {
            if let Err(error) = self.advance(&mut tick, ticket).await {
                warn!(
                    ticket = %ticket.issue.ticket,
                    state = %ticket.issue.state,
                    %error,
                    "cannot take the ticket's next step"
                );
            }
        }

        self.advance_releases(snapshot).await;
        self.forget_untracked(snapshot);
    }

    fn eligible(&mut self, ticket: &TicketObservation) -> bool {
        let id = &ticket.issue.ticket;
        let Some(repository) = self.config.repository(&id.repo) else {
            return false;
        };
        match trust::eligibility(&ticket.issue, repository) {
            Ok(()) => {
                self.memory.reported_ineligible.remove(id);
                true
            }
            Err(reason) => {
                if self.memory.reported_ineligible.insert(id.clone()) {
                    info!(ticket = %id, state = %ticket.issue.state, %reason, "not worked on");
                }
                false
            }
        }
    }

    async fn load_daily_cap(&self, tick: &mut Tick<'_>) -> PortResult<()> {
        let Some(limit) = self.config.budgets.daily else {
            return Ok(());
        };
        let midnight = tick
            .now
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .start_of_day()
            .map_or(tick.now, |day| day.timestamp());
        let manifests = self.ports.artifacts.manifests_since(midnight).await?;
        let spent = counted(&manifests, self.config.budgets.unit);
        debug!(%spent, %limit, "spent today");
        tick.daily_spent = Some(spent);
        Ok(())
    }

    /// Removing the `fournil::*` label, or closing the issue, cancels the ticket's run.
    async fn cancel_untracked(&mut self, tick: &Tick<'_>) {
        for run in &tick.active {
            let manifest = match self.ports.artifacts.manifest(run).await {
                Ok(Some(manifest)) => manifest,
                Ok(None) => continue,
                Err(error) => {
                    warn!(%run, %error, "cannot read the run's manifest");
                    continue;
                }
            };
            let ticket = &manifest.ticket;
            if !tick.snapshot.observed(&ticket.repo) || tick.snapshot.tracks(ticket) {
                continue;
            }
            info!(%ticket, %run, "the ticket is no longer tracked, cancelling its run");
            if let Err(error) = self.ports.runner.cancel(run).await {
                warn!(%ticket, %run, %error, "cannot cancel the run");
                continue;
            }
            match self.ports.artifacts.manifest(run).await {
                Ok(Some(cancelled)) => self.report_ends(tick, &[cancelled]).await,
                Ok(None) => {}
                Err(error) => warn!(%run, %error, "cannot read the cancelled run's manifest"),
            }
            if let Some((from, _)) = self.memory.entered.remove(ticket) {
                let version = self.version(tick, ticket);
                let moved = TicketMoved::new(
                    ticket,
                    Some(run),
                    version,
                    from,
                    Trigger::Unlabelled,
                    Next::Untracked,
                );
                self.log(tick, moved).await;
            }
        }
    }

    async fn advance_releases(&self, snapshot: &Snapshot) {
        for observed in &snapshot.repositories {
            let Some(repository) = self.config.repository(&observed.repo) else {
                continue;
            };
            if let Err(error) = self
                .ports
                .releases
                .advance(
                    repository,
                    &observed.milestones,
                    self.config.budgets.per_release,
                    snapshot.taken_at,
                    &snapshot.cause,
                )
                .await
            {
                warn!(repo = %observed.repo, %error, "cannot advance the repository's releases");
            }
        }
    }

    fn forget_untracked(&mut self, snapshot: &Snapshot) {
        let gone = |ticket: &TicketId| snapshot.observed(&ticket.repo) && !snapshot.tracks(ticket);
        self.memory.entered.retain(|t, _| !gone(t));
        self.memory.blocked_since.retain(|t, _| !gone(t));
        self.memory.reported_stuck.retain(|t| !gone(t));
        self.memory.reported_ineligible.retain(|t| !gone(t));
        self.memory.reported_ends.retain(|t, _| !gone(t));
    }

    /// Records the end of each of `runs` that is no longer active, once per run while this
    /// scheduler lives: a restart reports the ends again.
    async fn report_ends(&mut self, tick: &Tick<'_>, runs: &[Manifest]) {
        for run in runs {
            if history::status(run, &tick.active) == RunStatus::Active
                || self
                    .memory
                    .reported_ends
                    .get(&run.ticket)
                    .is_some_and(|reported| reported.contains(&run.run))
            {
                continue;
            }
            if self.log(tick, RunEnded::new(run)).await {
                self.memory
                    .reported_ends
                    .entry(run.ticket.clone())
                    .or_default()
                    .insert(run.run.clone());
            }
        }
    }

    fn repository(&self, repo: &RepoRef) -> &RepositoryConfig {
        self.config
            .repository(repo)
            .expect("only the tickets of a configured repository are advanced")
    }

    fn project(&self, repo: &RepoRef) -> &ProjectConfig {
        self.config
            .project_of(repo)
            .expect("only the tickets of a configured repository are advanced")
    }

    /// The repositories of the ticket's project, resolved once per tick.
    async fn project_repositories(
        &self,
        tick: &mut Tick<'_>,
        repo: &RepoRef,
    ) -> PortResult<Vec<MirrorSpec>> {
        let project = self.project(repo);
        if let Some(mirrors) = tick.projects.get(&project.name) {
            return Ok(mirrors.clone());
        }
        let mirrors = workspace::project_repositories(&self.ports.forge, project).await?;
        tick.projects.insert(project.name.clone(), mirrors.clone());
        Ok(mirrors)
    }

    /// The most the ticket's next run may spend: what is left of its own budget, of the day's
    /// and of its milestone's. `remaining` is `None` when the budget cannot count what the
    /// ticket spent.
    async fn budget(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        remaining: Option<Amount>,
    ) -> PortResult<Result<Amount, NoBudget>> {
        let Some(mut budget) = remaining.filter(|r| !r.is_spent()) else {
            return Ok(Err(NoBudget::Ticket));
        };
        if let (Some(limit), Some(spent)) = (self.config.budgets.daily, tick.daily_spent) {
            let left = limit.minus(spent);
            if left.is_spent() {
                let day = tick.now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
                let exceeded = DailyBudgetExceeded {
                    day,
                    spending: Spending::new(spent, limit),
                };
                self.report_cap(tick, exceeded.into()).await;
                return Ok(Err(NoBudget::Capped));
            }
            budget = budget.min(left);
        }
        if let (Some(limit), Some(milestone)) =
            (self.config.budgets.per_milestone, &ticket.issue.milestone)
        {
            let key = (ticket.issue.ticket.repo.clone(), milestone.title.clone());
            let spent = if let Some(spent) = tick.milestone_spent.get(&key) {
                *spent
            } else {
                let manifests = self
                    .ports
                    .artifacts
                    .milestone_manifests(&key.0, &key.1)
                    .await?;
                let spent = counted(&manifests, self.config.budgets.unit);
                tick.milestone_spent.insert(key.clone(), spent);
                spent
            };
            let left = limit.minus(spent);
            if left.is_spent() {
                let exceeded = MilestoneBudgetExceeded {
                    repository: (&key.0).into(),
                    milestone: key.1.clone(),
                    spending: Spending::new(spent, limit),
                };
                self.report_cap(tick, exceeded.into()).await;
                return Ok(Err(NoBudget::Capped));
            }
            budget = budget.min(left);
        }
        Ok(Ok(budget))
    }

    /// Counts a run's budget in what the caps see spent for the rest of the tick.
    fn reserve(tick: &mut Tick<'_>, ticket: &TicketObservation, budget: Amount) {
        if let Some(spent) = &mut tick.daily_spent {
            *spent = spent.plus(budget);
        }
        if let Some(milestone) = &ticket.issue.milestone {
            let key = (ticket.issue.ticket.repo.clone(), milestone.title.clone());
            if let Some(spent) = tick.milestone_spent.get_mut(&key) {
                *spent = spent.plus(budget);
            }
        }
    }

    /// Reports a spending cap once per day or per milestone, which the event's subject names.
    async fn report_cap(&mut self, tick: &Tick<'_>, exceeded: EventKind) {
        if !self.memory.reported_caps.insert(exceeded.subject()) {
            return;
        }
        warn!(
            subject = exceeded.subject(),
            "spending cap reached, no run starts"
        );
        self.log(tick, exceeded).await;
    }

    /// The ticket's version once it moves again in this tick.
    fn version(&mut self, tick: &Tick<'_>, ticket: &TicketId) -> i64 {
        let moves = self.memory.moves.entry(ticket.clone()).or_default();
        *moves += 1;
        ticket_version(tick.snapshot.taken_at, *moves)
    }

    /// Whether the event is in the log.
    async fn log(&self, tick: &Tick<'_>, kind: impl Into<EventKind>) -> bool {
        let event = NewEvent::new(Source::Scheduler, tick.now, &tick.snapshot.cause, kind);
        if let Err(error) = self.ports.events.append(&event).await {
            warn!(event_type = event.kind.type_name(), subject = event.kind.subject(), correlation_id = event.cause.correlation_id, %error, "cannot append to the event log");
            return false;
        }
        true
    }
}

/// What `runs` spent, in `unit`: a run with no price counts nothing in dollars.
fn counted(runs: &[Manifest], unit: Unit) -> Amount {
    runs.iter()
        .filter_map(|m| m.usage.in_unit(unit))
        .fold(Amount::zero(unit), Amount::plus)
}

/// Whether at least `limit` has passed between `since` and `now`.
fn older_than(now: jiff::Timestamp, since: jiff::Timestamp, limit: Duration) -> bool {
    jiff::SignedDuration::try_from(limit).is_ok_and(|limit| now.duration_since(since) >= limit)
}
