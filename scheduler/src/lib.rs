//! Drives each ticket through its lifecycle, within each repository's concurrency limit.

mod comments;
mod gates;
mod history;
mod plan;
pub mod ports;
mod publishing;
mod states;
mod trust;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use domain::budget::{Budget, Usage};
use domain::command::Command;
use domain::config::OperatorConfig;
use domain::event::{
    DailyBudgetExceeded, EventKind, NewEvent, RunEnded, Source, Spending, TicketMoved, role_name,
    ticket_version,
};
use domain::lifecycle::{InvalidTransition, Next, Trigger};
use domain::observation::{Snapshot, TicketObservation};
use domain::outcome::Role;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::BrokerAccesses;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, Repositories, Tickets};
use domain::ports::gateway::{ModelLeases, Opening, SharedDay};
use domain::ports::runner::{FiledRun, Runs, Stopping};
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::repository::RepositorySettings;
use domain::run::{Allotment, Charge, Manifest, MirrorSpec, RunEnd, RunId, RunModel, Usd};
use domain::ticket::{TicketId, TicketState};
use domain::workspace::{Directory, Managed, Stay, Workspace};
use futures_util::stream::{self, StreamExt};
use tokio::time::Instant;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::history::{History, RunStatus};
use crate::plan::Plan;
use crate::ports::{Publisher, StuckAlerts, Unavailable, Workspaces};

/// How many of a workspace's repositories are read at once for its runs' context, and how long
/// reading them all may hold a tick.
const MIRRORS_AT_ONCE: usize = 8;
const MIRRORS_WITHIN: Duration = Duration::from_secs(30);
/// How long a tick may wait in all for such contexts, past which it reads no other.
const CONTEXTS_WITHIN: Duration = Duration::from_mins(1);

/// Everything the scheduler reads and acts through.
pub struct Ports<F, R, A, L, P, W, S, G, B> {
    pub forge: F,
    pub runs: R,
    pub artifacts: A,
    pub events: L,
    pub publisher: P,
    pub workspaces: W,
    pub stuck_alerts: S,
    pub leases: G,
    pub broker: B,
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Port(#[from] PortError),
    #[error(transparent)]
    Lifecycle(#[from] InvalidTransition),
    /// Not a failure: the step goes on at a later tick.
    #[error("the step waits, for the publisher or for the next day's budget")]
    Waiting,
}

/// What the scheduler remembers between ticks. Losing it in a restart only repeats a
/// notification or a review: the forges and the artifact store hold the state.
#[derive(Debug, Default)]
struct Memory {
    /// When the scheduler last moved each ticket, and to which state.
    entered: BTreeMap<TicketId, (TicketState, jiff::Timestamp)>,
    reported_ineligible: BTreeSet<TicketId>,
    /// The `blocked_since` each ticket was last reported stuck for, also in the database.
    reported_stuck: BTreeMap<TicketId, jiff::Timestamp>,
    /// The repositories no workspace can work in, reported once until one can.
    reported_idle: BTreeSet<RepoRef>,
    /// The repositories no connection reached at the first tick after the last switch.
    unreached: BTreeSet<RepoRef>,
    /// Whether a switch to other connections was tried since the last tick.
    switched: bool,
    /// The budgets whose spent day is reported already, so each is reported once.
    reported_days: BTreeSet<(Uuid, jiff::civil::Date)>,
    /// The reviewer runs whose verdict is on the pull request already.
    posted_verdicts: BTreeSet<RunId>,
    /// The runs whose end is in the event log already, by ticket.
    reported_ends: BTreeMap<TicketId, BTreeSet<RunId>>,
    /// How many times each ticket moved in the current tick, which its version counts.
    moves: BTreeMap<TicketId, i64>,
    /// The turn of each workspace with tickets, the lowest first, and the last one given: a
    /// workspace takes a new one when it is first seen, and when its context is read.
    turns: BTreeMap<Uuid, u64>,
    last_turn: u64,
}

impl Memory {
    /// The turn of each workspace of `tickets`, the lowest first. New ones come after those that
    /// wait already, so that no number of them holds back the others.
    fn take_turns(
        &mut self,
        tickets: &[&TicketObservation],
        tick: &Tick<'_>,
    ) -> BTreeMap<Uuid, u64> {
        let workspaces = &tick.directory.workspaces;
        self.turns.retain(|id, _| workspaces.contains_key(id));
        for ticket in tickets {
            let workspace = tick.stay(&ticket.issue.ticket.repo).workspace;
            if !self.turns.contains_key(&workspace) {
                self.take_turn(workspace);
            }
        }
        self.turns.clone()
    }

    fn take_turn(&mut self, workspace: Uuid) {
        self.last_turn += 1;
        self.turns.insert(workspace, self.last_turn);
    }
}

/// What one tick knows beyond the snapshot, and what it has already spent.
struct Tick<'s> {
    snapshot: &'s Snapshot,
    directory: &'s Directory,
    now: jiff::Timestamp,
    active: BTreeSet<RunId>,
    /// The tickets whose run was asked for and has not started, so has no manifest yet.
    starting: BTreeSet<TicketId>,
    /// The runs asked to stop already.
    cancelling: BTreeSet<RunId>,
    /// The plan of the ticket being advanced, resolved before its step.
    plan: Option<Plan<'s>>,
    /// What the runs started since midnight, UTC, spent of each budget, read once a daily
    /// amount needs it.
    today: Option<BTreeMap<Uuid, Usd>>,
    /// The models opened in this tick, by workspace, provider and model.
    models: BTreeMap<(Uuid, Uuid, String), Result<RunModel, Unavailable>>,
    /// The tickets of each repository in `running`, which the concurrency limit counts.
    running: BTreeMap<RepoRef, u32>,
    /// The runs going or asked for in the quota of each holder, whichever workspace and role.
    counted: BTreeMap<Uuid, u32>,
    /// The repositories the agents of each workspace read, `None` for one that could not be.
    mirrors: BTreeMap<(Uuid, RepoRef), Option<MirrorSpec>>,
    /// What the step of the ticket being advanced asked of the publisher.
    asked: Vec<Command>,
    /// How long it waited for the context of the runs it starts.
    waited: Duration,
}

impl<'s> Tick<'s> {
    fn new(snapshot: &'s Snapshot, directory: &'s Directory, filed: &[FiledRun]) -> Self {
        let going = || filed.iter().filter(|filed| !filed.ended);
        let mut counted = BTreeMap::new();
        for filed in going() {
            *counted.entry(filed.quota_holder).or_default() += 1;
        }
        Self {
            snapshot,
            directory,
            now: snapshot.taken_at,
            active: going().map(|filed| filed.run.clone()).collect(),
            starting: going()
                .filter(|filed| filed.started_at.is_none())
                .map(|filed| filed.ticket.clone())
                .collect(),
            cancelling: going()
                .filter(|filed| filed.stopping.is_some())
                .map(|filed| filed.run.clone())
                .collect(),
            plan: None,
            today: None,
            models: BTreeMap::new(),
            running: BTreeMap::new(),
            counted,
            mirrors: BTreeMap::new(),
            asked: Vec::new(),
            waited: Duration::ZERO,
        }
    }

    fn plan(&self) -> Plan<'s> {
        self.plan.expect("a ticket is advanced under its plan")
    }

    /// Counts the run about to be asked for in its workspace's quota: before the call, whose
    /// failure may come after the run was filed.
    fn count_run(&mut self) {
        let holder = self.plan().workspace.quota.holder;
        *self.counted.entry(holder).or_default() += 1;
    }

    fn managed(&self, repo: &RepoRef) -> &'s Managed {
        self.directory
            .repositories
            .get(repo)
            .expect("only the tickets of a managed repository are advanced")
    }

    /// The stay of the workspace that manages `repo`, whose tickets are advanced.
    fn stay(&self, repo: &RepoRef) -> Stay {
        self.managed(repo).stay
    }

    fn settings(&self, repo: &RepoRef) -> &'s RepositorySettings {
        &self.managed(repo).settings
    }
}

/// How many tickets of each repository have an author at work: those in `running`, and those whose
/// author goes on until its run is stopped, whatever became of the label.
fn running(tickets: &[&TicketObservation], filed: &[FiledRun]) -> BTreeMap<RepoRef, u32> {
    let labelled = tickets
        .iter()
        .filter(|ticket| ticket.issue.state == TicketState::Running)
        .map(|ticket| &ticket.issue.ticket);
    let authored = filed
        .iter()
        .filter(|filed| !filed.ended)
        .filter(|filed| {
            let started = filed.announcement.as_ref().map(|(started, _)| started);
            started.is_some_and(|started| started.role == role_name(Role::Author))
        })
        .map(|filed| &filed.ticket);
    let mut running = BTreeMap::new();
    for ticket in labelled.chain(authored).collect::<BTreeSet<_>>() {
        *running.entry(ticket.repo.clone()).or_default() += 1;
    }
    running
}

/// Whether the run of `manifest`, asked to stop, ended as `end` rather than on its own. One past
/// its time whose runner died meanwhile leaves no end, and would be resumed for free without one.
fn stopped_as(manifest: &Manifest, end: &RunEnd) -> bool {
    match &manifest.end {
        Some(RunEnd::Cancelled) => true,
        None => *end == RunEnd::TimedOut,
        Some(_) => false,
    }
}

/// Why a run cannot start now.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NoRun {
    /// The budget's amount per ticket is spent, or a run of the ticket has no price to count in
    /// it: the ticket needs a human.
    Ticket,
    /// Another run of the ticket is going, no runner takes any, the quota of the workspace's
    /// creator is used up, the budget's day is spent, or no connection reaches the repository: the
    /// ticket waits.
    Wait,
    /// The workspace cannot give the run its model: the ticket needs a human, told why.
    Model(Trigger, String),
}

/// The model of a run about to start, its credential opened, and what it may spend.
struct Grant {
    model: RunModel,
    budget: Option<Usd>,
    day: Option<SharedDay>,
}

/// The scheduler: exactly one is active at a time.
pub struct Scheduler<F, R, A, L, P, W, S, G, B> {
    ports: Ports<F, R, A, L, P, W, S, G, B>,
    config: OperatorConfig,
    /// Whether a runner takes the runs asked for.
    runs: bool,
    memory: Memory,
}

impl<F, R, A, L, P, W, S, G, B> Scheduler<F, R, A, L, P, W, S, G, B>
where
    F: Tickets + ChangeRequests + Repositories,
    R: Runs,
    A: ArtifactStore,
    L: EventLog,
    P: Publisher,
    W: Workspaces,
    S: StuckAlerts,
    G: ModelLeases,
    B: BrokerAccesses,
{
    #[must_use]
    pub fn new(ports: Ports<F, R, A, L, P, W, S, G, B>, config: OperatorConfig) -> Self {
        Self {
            ports,
            config,
            runs: true,
            memory: Memory::default(),
        }
    }

    /// Tells that the repositories of the connections that no longer serve were switched to others,
    /// or that it was tried. Several ticks may follow.
    pub fn switched(&mut self) {
        self.memory.switched = true;
    }

    /// For a scheduler no runner stands beside: a ticket whose next step is a run waits, in the
    /// state it is in.
    #[must_use]
    pub fn without_runner(self) -> Self {
        Self {
            runs: false,
            ..self
        }
    }

    /// Takes the next step of every ticket the snapshot shows, the most urgent first, then the
    /// longest ready, so a free slot goes to it. Each step is read again from the forges,
    /// the artifact store and the workspaces, so a restart resumes where the last instance stopped: a run still alive is
    /// waited on, a run that died with it is resumed, and a publication is done again.
    pub async fn tick(&mut self, snapshot: &Snapshot) {
        self.memory.moves.clear();
        let filed_runs = match self.ports.runs.list().await {
            Ok(filed) => filed,
            Err(error) => {
                warn!(%error, "cannot list the runs, skipping this tick");
                return;
            }
        };
        let directory = match self.ports.workspaces.directory().await {
            Ok(directory) => directory,
            Err(error) => {
                warn!(%error, "cannot read the workspaces, skipping this tick");
                return;
            }
        };
        let mut tick = Tick::new(snapshot, &directory, &filed_runs);
        let unlogged = self.announce(&filed_runs).await;
        let unsettled = self.settle_leases(&tick).await;
        self.cancel_untracked(&tick, &filed_runs).await;
        if std::mem::take(&mut self.memory.switched) {
            self.disconnect_unreached(&tick, &filed_runs).await;
        }
        self.cancel_capped(&mut tick).await;
        let unsettled = match unsettled {
            Ok(unsettled) => unsettled,
            Err(error) => {
                warn!(%error, "cannot count what the runs no longer going used, taking no ticket further this tick");
                return;
            }
        };
        let unsettled = self
            .close_runs(&tick, &filed_runs, unsettled, &unlogged)
            .await;
        // Before any run is asked for: the ticket of one that never started has its messages to
        // read again.
        if let Err(error) = self.ports.broker.sweep().await {
            warn!(%error, "cannot delete the accesses to the broker of the runs no longer filed");
        }
        self.report_idle(&directory, snapshot);
        let filed = match self.ports.publisher.tickets().await {
            Ok(filed) => filed,
            Err(error) => {
                warn!(%error, "cannot read the publisher's queue, taking no ticket further this tick");
                return;
            }
        };
        self.withdraw(&tick, &filed).await;

        let mut tickets: Vec<_> = snapshot
            .tickets()
            .filter(|t| {
                let repo = &t.issue.ticket.repo;
                // What was read before the workspace took the repository over is not its own.
                workable(&directory, repo).is_some()
                    && tick.stay(repo).since <= snapshot.taken_at
                    && self.eligible(&directory, t)
            })
            .collect();
        let turns = self.memory.take_turns(&tickets, &tick);
        tickets.sort_by_cached_key(|t| {
            let ticket = &t.issue.ticket;
            let workspace = tick.stay(&ticket.repo).workspace;
            let priority = tick.settings(&ticket.repo).priority(&t.issue.labels);
            let priority = priority.unwrap_or(usize::MAX);
            (turns[&workspace], priority, t.issue.ready_at, ticket)
        });
        tick.running = running(&tickets, &filed_runs);
        for ticket in tickets {
            if unsettled.contains(&ticket.issue.ticket) {
                warn!(ticket = %ticket.issue.ticket, "cannot count all the ticket used, leaving it for the next tick");
                continue;
            }
            if tick.starting.contains(&ticket.issue.ticket) {
                debug!(ticket = %ticket.issue.ticket, "the ticket's run is starting, leaving it for the next tick");
                continue;
            }
            let advanced = self.advance(&mut tick, ticket).await;
            let asked = std::mem::take(&mut tick.asked);
            let waiting = matches!(advanced, Err(Error::Waiting));
            if !asked.is_empty() || filed.iter().any(|(_, t)| *t == ticket.issue.ticket) {
                self.settle(&ticket.issue.ticket, waiting, &asked).await;
            }
            if waiting {
                debug!(ticket = %ticket.issue.ticket, state = %ticket.issue.state, "the step waits, with what it asked of the publisher");
            } else if let Err(error) = advanced {
                warn!(
                    ticket = %ticket.issue.ticket,
                    state = %ticket.issue.state,
                    %error,
                    "cannot take the ticket's next step"
                );
            }
        }

        self.forget_untracked(&directory, snapshot);
    }

    /// Closes the leases of the runs no longer going, which a fournil that died left, and
    /// records what those runs used before anything counts it: every other run is
    /// active until its lease is closed, and none starts meanwhile.
    ///
    /// Returns the tickets of the runs whose usage could not be recorded, which would be given more
    /// than they have left: they alone wait, so that one lease that never closes stops no other.
    ///
    /// # Errors
    ///
    /// The leases or a manifest cannot be read.
    async fn settle_leases(&self, tick: &Tick<'_>) -> PortResult<BTreeSet<TicketId>> {
        let active: Vec<_> = tick.active.iter().cloned().collect();
        let mut unsettled = BTreeSet::new();
        for (run, metered) in self.ports.leases.settle_all_but(&active).await? {
            let manifest = self.ports.artifacts.manifest(&run).await?;
            let Some(metered) = metered else {
                unsettled.extend(manifest.map(|manifest| manifest.ticket));
                continue;
            };
            if let Some(manifest) = manifest
                && let ticket = manifest.ticket.clone()
                && let Err(error) = self.record_usage(manifest, metered.usage).await
            {
                warn!(%run, %error, "cannot record what a run no longer going used");
                unsettled.insert(ticket);
                continue;
            }
            if let Err(error) = self.ports.leases.forget(&run).await {
                warn!(%run, %error, "cannot delete a closed lease, trying again at the next tick");
            }
        }
        Ok(unsettled)
    }

    async fn record_usage(&self, mut manifest: Manifest, usage: Usage) -> PortResult<()> {
        if manifest.usage.tokens >= usage.tokens {
            return Ok(());
        }
        info!(run = %manifest.run, tokens = usage.tokens.0, cost = ?usage.cost, "recording what a run left behind used");
        manifest.usage = usage;
        self.ports.artifacts.save_manifest(&manifest).await
    }

    /// Reports once each observed repository no workspace can work in: none holds it, or the
    /// one that does has no default models.
    fn report_idle(&mut self, directory: &Directory, snapshot: &Snapshot) {
        for observed in &snapshot.repositories {
            let repo = &observed.repo;
            if workable(directory, repo).is_some() {
                self.memory.reported_idle.remove(repo);
            } else if self.memory.reported_idle.insert(repo.clone()) {
                match directory.workspace_of(repo) {
                    None => info!(%repo, "no workspace holds the repository, no work starts there"),
                    Some(workspace) => info!(
                        %repo,
                        workspace = %workspace.id,
                        "the workspace has no default models, no work starts there"
                    ),
                }
            }
        }
    }

    fn eligible(&mut self, directory: &Directory, ticket: &TicketObservation) -> bool {
        let id = &ticket.issue.ticket;
        let Some(managed) = directory.repositories.get(&id.repo) else {
            return false;
        };
        match trust::eligibility(&ticket.issue, &managed.settings) {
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

    /// Logs the start of each run whose engine runs: one that never started has none. Returns the
    /// runs whose start could not be logged, tried again at the next tick.
    async fn announce(&self, filed: &[FiledRun]) -> BTreeSet<RunId> {
        let mut unlogged = BTreeSet::new();
        for run in filed.iter().filter(|filed| !filed.announced) {
            let (Some(at), Some((started, cause))) = (run.started_at, &run.announcement) else {
                continue;
            };
            // First: the start is logged once, and tried again as long as it is not.
            if let Err(error) = self.ports.broker.started(&run.run).await {
                warn!(run = %run.run, %error, "cannot record the messages the run was handed");
                unlogged.insert(run.run.clone());
                continue;
            }
            let event = NewEvent::new(Source::Scheduler, at, cause, started.clone());
            if !self.append(&event).await {
                unlogged.insert(run.run.clone());
            } else if let Err(error) = self.ports.runs.announced(&run.run).await {
                warn!(run = %run.run, %error, "cannot record that the run's start is logged");
            }
        }
        unlogged
    }

    /// Reports how each run that is over ended, even one whose ticket is no longer tracked, then
    /// forgets it. One whose start is not logged, or whose usage or manifest cannot be read, waits for the next tick.
    /// Returns the `unsettled` tickets, with those whose run lost its connection or went past its
    /// time and could not be recorded so: the first would count as an attempt, the second as none.
    async fn close_runs(
        &mut self,
        tick: &Tick<'_>,
        filed: &[FiledRun],
        mut unsettled: BTreeSet<TicketId>,
        unlogged: &BTreeSet<RunId>,
    ) -> BTreeSet<TicketId> {
        for filed in filed.iter().filter(|filed| filed.ended) {
            let run = &filed.run;
            let stopped = match filed.stopping {
                Some(Stopping::ConnectionLost) => Some(RunEnd::ConnectionUnusable),
                Some(Stopping::TimedOut) => Some(RunEnd::TimedOut),
                Some(Stopping::Cancelled) | None => None,
            };
            if unsettled.contains(&filed.ticket) {
                continue;
            }
            if unlogged.contains(run) {
                if stopped.is_some() {
                    unsettled.insert(filed.ticket.clone());
                }
                continue;
            }
            if let Some(failure) = &filed.failure {
                warn!(ticket = %filed.ticket, %run, failure, "the run did not start");
            }
            match self.ports.artifacts.manifest(run).await {
                Ok(Some(mut manifest)) => {
                    if let Some(end) = stopped.as_ref().filter(|end| stopped_as(&manifest, end)) {
                        manifest.end = Some(end.clone());
                        manifest.ended_at = manifest.ended_at.or(Some(tick.now));
                        if let Err(error) = self.ports.artifacts.save_manifest(&manifest).await {
                            warn!(%run, ?end, %error, "cannot record why the run was stopped");
                            unsettled.insert(filed.ticket.clone());
                            continue;
                        }
                    }
                    self.report_ends(tick, &[manifest]).await;
                    let reported = self.memory.reported_ends.get(&filed.ticket);
                    if !reported.is_some_and(|reported| reported.contains(run)) {
                        continue;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    warn!(%run, %error, "cannot read the run's manifest");
                    if stopped.is_some() {
                        unsettled.insert(filed.ticket.clone());
                    }
                    continue;
                }
            }
            if let Err(error) = self.ports.runs.forget(run).await {
                warn!(%run, %error, "cannot forget the run, trying again at the next tick");
            }
        }
        unsettled
    }

    /// Removing the `fournil::*` label, closing the issue, or detaching the repository from the
    /// workspace the run counts against cancels the ticket's run, even when the workspace attached
    /// it again since: the run reads the projects the repository was in before.
    async fn cancel_untracked(&mut self, tick: &Tick<'_>, filed: &[FiledRun]) {
        for filed in filed
            .iter()
            .filter(|filed| !filed.ended && filed.stopping.is_none())
        {
            let FiledRun { run, ticket, .. } = filed;
            let managed = tick.directory.manages(filed.workspace, &ticket.repo)
                && filed.filed_at >= tick.stay(&ticket.repo).since;
            let tracked = !tick.snapshot.observed(&ticket.repo) || tick.snapshot.tracks(ticket);
            if managed && tracked {
                continue;
            }
            info!(%ticket, %run, managed, "the ticket is no longer tracked, cancelling its run");
            if let Err(error) = self.ports.runs.cancel(run).await {
                warn!(%ticket, %run, %error, "cannot cancel the run");
                continue;
            }
            if let Some((from, _)) = self.memory.entered.remove(ticket).filter(|_| managed) {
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

    /// Stops the runs of the repositories no connection reaches, whose work could not be published,
    /// once two switches in a row left them so: one may have failed.
    async fn disconnect_unreached(&mut self, tick: &Tick<'_>, filed: &[FiledRun]) {
        let unreached: BTreeSet<_> = tick
            .directory
            .repositories
            .iter()
            .filter(|(_, managed)| !managed.connected)
            .map(|(repo, _)| repo.clone())
            .collect();
        let before = std::mem::replace(&mut self.memory.unreached, unreached);
        for FiledRun { run, ticket, .. } in filed
            .iter()
            .filter(|filed| !filed.ended && filed.stopping.is_none())
            .filter(|filed| tick.directory.manages(filed.workspace, &filed.ticket.repo))
        {
            if !before.contains(&ticket.repo) || !self.memory.unreached.contains(&ticket.repo) {
                continue;
            }
            info!(%ticket, %run, "no connection reaches the repository any more, stopping its run");
            if let Err(error) = self.ports.runs.disconnect(run).await {
                warn!(%ticket, %run, %error, "cannot stop the run");
            }
        }
    }

    /// The model `choice` of `workspace`, opened once per tick.
    async fn model(
        &self,
        tick: &mut Tick<'_>,
        workspace: Uuid,
        choice: &domain::workspace::ModelChoice,
    ) -> PortResult<Result<RunModel, Unavailable>> {
        let key = (workspace, choice.provider, choice.model.clone());
        if let Some(model) = tick.models.get(&key) {
            return Ok(model.clone());
        }
        let model = self.ports.workspaces.model(workspace, choice).await?;
        if let Err(unavailable) = &model {
            warn!(%workspace, provider = %choice.provider, model = choice.model, reason = %unavailable, "cannot open the model");
        }
        tick.models.insert(key, model.clone());
        Ok(model)
    }

    fn forget_untracked(&mut self, directory: &Directory, snapshot: &Snapshot) {
        let gone = |ticket: &TicketId| {
            !directory.repositories.contains_key(&ticket.repo) || publishing::gone(snapshot, ticket)
        };
        self.memory.entered.retain(|t, _| !gone(t));
        self.memory.reported_ineligible.retain(|t| !gone(t));
        self.memory.reported_stuck.retain(|t, _| !gone(t));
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

    /// Every repository of the projects `repo` is in, itself included, each through the
    /// workspace's own connection. Each is resolved once per tick.
    ///
    /// # Errors
    ///
    /// One of them cannot be read: a run never starts with part of its context missing.
    async fn mirrors(
        &mut self,
        tick: &mut Tick<'_>,
        repo: &RepoRef,
    ) -> PortResult<Vec<MirrorSpec>> {
        let workspace = tick.plan().workspace;
        let repositories = workspace.beside(repo);
        let known = |tick: &Tick<'_>, repo: &RepoRef| {
            let mirror = tick.mirrors.get(&(workspace.id, repo.clone()))?;
            Some(mirror.clone())
        };
        if repositories
            .iter()
            .any(|repo| known(tick, repo) == Some(None))
        {
            return Err(PortError::Transient(
                "its context could not be read in this tick".into(),
            ));
        }
        let missing: Vec<&RepoRef> = repositories
            .iter()
            .copied()
            .filter(|repo| known(tick, repo).is_none())
            .collect();
        if !missing.is_empty() {
            if tick.waited >= CONTEXTS_WITHIN {
                return Err(PortError::Transient(
                    "the tick waited too long for other contexts, this workspace goes before them at the next".into(),
                ));
            }
            self.memory.take_turn(workspace.id);
            let since = Instant::now();
            // Each ticket that reads one of them would wait for the same failure again.
            for repo in &missing {
                tick.mirrors.insert((workspace.id, (*repo).clone()), None);
            }
            let mut failure = None;
            let reading = stream::iter(missing)
                .map(|repo| self.ports.workspaces.mirror(workspace.id, repo))
                .buffered(MIRRORS_AT_ONCE);
            let read = tokio::time::timeout(MIRRORS_WITHIN, async {
                let mut reading = std::pin::pin!(reading);
                while let Some(mirror) = reading.next().await {
                    match mirror {
                        Ok(mirror) => {
                            let key = (workspace.id, mirror.repo.clone());
                            tick.mirrors.insert(key, Some(mirror));
                        }
                        Err(error) => failure = failure.take().or(Some(error)),
                    }
                }
            })
            .await;
            tick.waited += since.elapsed();
            if read.is_err() {
                return Err(PortError::Transient(
                    "reading its context took too long".into(),
                ));
            }
            if let Some(error) = failure {
                return Err(error);
            }
        }
        Ok(repositories
            .into_iter()
            .filter_map(|repo| known(tick, repo).flatten())
            .collect())
    }

    /// Lets `run` reach its model, with what it may spend.
    async fn open(&self, run: &RunId, grant: Grant) -> PortResult<Allotment> {
        let opening = Opening {
            run: run.clone(),
            model: grant.model,
            budget: grant.budget,
            day: grant.day,
        };
        let gateway = self.ports.leases.open(&opening).await?;
        Ok(Allotment {
            model: opening.model.leased(gateway),
            budget: opening.budget,
        })
    }

    /// The model of the ticket's next run of `role`, and the most it may spend: what is left of
    /// its budget's amount per ticket or of its day, whichever is less. The day itself is
    /// shared with the budget's other runs.
    async fn allot(
        &mut self,
        tick: &mut Tick<'_>,
        repo: &RepoRef,
        history: &History<'_>,
        role: Role,
    ) -> PortResult<Result<Grant, NoRun>> {
        if !tick.managed(repo).connected {
            return Ok(Err(NoRun::Wait));
        }
        // What that run will have spent by its end is not known: both would get what it has left.
        if !history.going().is_empty() {
            return Ok(Err(NoRun::Wait));
        }
        if !self.runs {
            debug!(?role, "no runner takes the run, the ticket waits");
            return Ok(Err(NoRun::Wait));
        }
        let plan = tick.plan();
        let quota = plan.workspace.quota;
        let limit = quota
            .concurrent_runs
            .unwrap_or(self.config.quotas.concurrent_runs)
            .get();
        let counted = tick.counted.get(&quota.holder).copied().unwrap_or_default();
        if counted >= limit {
            debug!(workspace = %plan.workspace.id, holder = %quota.holder, counted, limit, ?role, "the quota's runs are all going, the ticket waits");
            return Ok(Err(NoRun::Wait));
        }
        let mut left = None;
        let mut shared = None;
        if let Some(per_ticket) = plan.per_ticket() {
            let used = history.usage();
            let Some(spent) = used.cost.filter(|_| !used.spends(Some(per_ticket))) else {
                return Ok(Err(NoRun::Ticket));
            };
            left = Some(per_ticket - spent);
        }
        if let Some(budget) = plan.budget {
            let Some(day) = self.left_today(tick, plan.workspace.id, budget).await? else {
                return Ok(Err(NoRun::Wait));
            };
            shared = day;
            left = match (left, day.map(|day| day.limit - day.spent)) {
                (Some(ticket), Some(day)) => Some(Usd(ticket.0.min(day.0))),
                (ticket, day) => ticket.or(day),
            };
        }
        let Some(choice) = plan.model(role) else {
            let reason = format!("the workspace has no model for the {role:?} role");
            return Ok(Err(NoRun::Model(Trigger::ModelUnavailable, reason)));
        };
        let model = match self.model(tick, plan.workspace.id, choice).await? {
            Ok(model) if plan.budget.is_some() && !model.priced() => {
                return Ok(Err(NoRun::Model(Trigger::ModelUnpriced, unpriced(&model))));
            }
            Ok(model) => model,
            Err(unavailable) => {
                return Ok(Err(NoRun::Model(
                    Trigger::ModelUnavailable,
                    unavailable.to_string(),
                )));
            }
        };
        Ok(Ok(Grant {
            model,
            budget: left,
            day: shared,
        }))
    }

    /// The day of `budget`, which has some left: `Some(None)` when it has no daily amount, and
    /// `None` once it is spent, which is reported.
    async fn left_today(
        &mut self,
        tick: &mut Tick<'_>,
        workspace: Uuid,
        budget: &Budget,
    ) -> PortResult<Option<Option<SharedDay>>> {
        let Some(limit) = budget.daily else {
            return Ok(Some(None));
        };
        let spent = self.spent_today(tick, budget.id).await?;
        let day = tick.now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
        if spent < limit {
            return Ok(Some(Some(SharedDay {
                budget: budget.id,
                day,
                limit,
                spent,
            })));
        }
        if self.memory.reported_days.insert((budget.id, day)) {
            warn!(%workspace, budget = %budget.id, %day, %spent, %limit, "the budget's day is spent, none of its tickets goes on");
            let exceeded = DailyBudgetExceeded {
                day,
                workspace_id: workspace,
                budget_id: budget.id,
                budget_name: budget.name.clone(),
                spending: Spending {
                    spent_usd: spent,
                    limit_usd: limit,
                },
            };
            self.log(tick, exceeded).await;
        }
        Ok(None)
    }

    /// What the runs started today and counted in `budget` spent, those still going included.
    async fn spent_today(&self, tick: &mut Tick<'_>, budget: Uuid) -> PortResult<Usd> {
        if tick.today.is_none() {
            let midnight = tick
                .now
                .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .start_of_day()
                .map_or(tick.now, |day| day.timestamp());
            let runs = self.ports.artifacts.manifests_since(midnight).await?;
            tick.today = Some(spent_by_budget(&runs));
        }
        let spent = tick.today.as_ref().and_then(|today| today.get(&budget));
        Ok(spent.copied().unwrap_or_default())
    }

    /// Stops every run counted in a budget whose day is spent: its ticket waits, and goes on
    /// the next day where it stopped.
    async fn cancel_capped(&mut self, tick: &mut Tick<'_>) {
        for run in &tick.active.clone() {
            if tick.cancelling.contains(run) {
                continue;
            }
            let charge = match self.ports.artifacts.manifest(run).await {
                Ok(manifest) => manifest.filter(|m| m.end.is_none()).and_then(|m| m.charge),
                Err(error) => {
                    warn!(%run, %error, "cannot read the run's manifest");
                    continue;
                }
            };
            let directory = tick.directory;
            let Some((workspace, budget)) = charge.and_then(|c| counted_in(directory, &c)) else {
                continue;
            };
            match self.left_today(tick, workspace, budget).await {
                Ok(Some(_)) => continue,
                Ok(None) => {}
                Err(error) => {
                    warn!(%run, %error, "cannot read what the budget's day spent");
                    continue;
                }
            }
            info!(%run, budget = %budget.id, "the budget's day is spent, stopping the run");
            if let Err(error) = self.ports.runs.cancel(run).await {
                warn!(%run, %error, "cannot cancel the run");
            }
        }
    }

    /// The ticket's version once it moves again in this tick.
    fn version(&mut self, tick: &Tick<'_>, ticket: &TicketId) -> i64 {
        let moves = self.memory.moves.entry(ticket.clone()).or_default();
        *moves += 1;
        ticket_version(tick.snapshot.taken_at, *moves)
    }

    /// Whether the event is in the log.
    async fn log(&self, tick: &Tick<'_>, kind: impl Into<EventKind>) -> bool {
        self.append(&NewEvent::new(
            Source::Scheduler,
            tick.now,
            &tick.snapshot.cause,
            kind,
        ))
        .await
    }

    async fn append(&self, event: &NewEvent) -> bool {
        if let Err(error) = self.ports.events.append(event).await {
            warn!(event_type = event.kind.type_name(), subject = event.kind.subject(), correlation_id = event.cause.correlation_id, %error, "cannot append to the event log");
            return false;
        }
        true
    }
}

/// What `runs` spent of each budget they count in.
fn spent_by_budget(runs: &[Manifest]) -> BTreeMap<Uuid, Usd> {
    let mut spent = BTreeMap::new();
    for run in runs {
        let budget = run.charge.as_ref().and_then(|charge| charge.budget);
        if let Some((budget, cost)) = budget.zip(run.usage.cost) {
            let total: &mut Usd = spent.entry(budget).or_default();
            *total = *total + cost;
        }
    }
    spent
}

/// The budget `charge` names, as its workspace has it now, and that workspace.
fn counted_in<'d>(directory: &'d Directory, charge: &Charge) -> Option<(Uuid, &'d Budget)> {
    let workspace = directory.workspaces.get(&charge.workspace)?;
    Some((workspace.id, workspace.budget(charge.budget?)?))
}

/// The workspace that holds `repo` and its defaults, when it can work there.
fn workable<'d>(
    directory: &'d Directory,
    repo: &RepoRef,
) -> Option<(&'d Workspace, &'d domain::workspace::Defaults)> {
    let workspace = directory.workspace_of(repo)?;
    Some((workspace, workspace.defaults.as_ref()?))
}

fn unpriced(model: &RunModel) -> String {
    format!(
        "the model `{}` has no price, which a budget needs",
        model.id.0
    )
}

/// Whether at least `limit` has passed between `since` and `now`.
fn older_than(now: jiff::Timestamp, since: jiff::Timestamp, limit: Duration) -> bool {
    jiff::SignedDuration::try_from(limit).is_ok_and(|limit| now.duration_since(since) >= limit)
}
