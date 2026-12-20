//! Drives each ticket through its lifecycle, within each repository's concurrency limit.

mod comments;
mod gates;
mod history;
mod plan;
pub mod ports;
mod states;
mod trust;
mod workspace;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use domain::budget::{Amount, Unit};
use domain::config::{OperatorConfig, ProjectConfig, RepositoryConfig};
use domain::event::{
    DailyBudgetExceeded, EventKind, MilestoneBudgetExceeded, NewEvent, RunEnded, Source, Spending,
    TicketMoved, ticket_version,
};
use domain::lifecycle::{InvalidTransition, Next, Trigger};
use domain::observation::{Snapshot, TicketObservation};
use domain::outcome::Role;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, Repositories, Tickets};
use domain::ports::runner::Runner;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{Allotment, Charge, Manifest, MirrorSpec, Releaser, RunId, RunModel};
use domain::ticket::{TicketId, TicketState};
use domain::workspace::{Directory, Stay, Workspace};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::history::{History, RunStatus};
use crate::plan::Plan;
use crate::ports::{Publisher, ReleaseCircuit, Reviewer, Unavailable, Workspaces};

/// Everything the scheduler reads and acts through.
pub struct Ports<F, R, A, L, P, V, C, W> {
    pub forge: F,
    pub runner: R,
    pub artifacts: A,
    pub events: L,
    pub publisher: P,
    pub reviewer: V,
    pub releases: C,
    pub workspaces: W,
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
    /// The repositories no workspace can work in, reported once until one can.
    reported_idle: BTreeSet<RepoRef>,
    /// The workspaces whose releaser cannot run, reported once until it can.
    reported_releasers: BTreeSet<Uuid>,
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
    directory: &'s Directory,
    now: jiff::Timestamp,
    active: BTreeSet<RunId>,
    /// The plan of the ticket being advanced, resolved before its step.
    plan: Option<Plan<'s>>,
    /// The runs started since midnight, UTC, read once a daily cap needs them.
    today: Option<Vec<Manifest>>,
    /// What each budget with a daily cap spent today, and the runs started in this tick may
    /// spend.
    daily_spent: BTreeMap<Charge, Amount>,
    milestone_spent: BTreeMap<(Charge, RepoRef, String), Amount>,
    /// The models opened in this tick, by workspace, provider and model.
    models: BTreeMap<(Uuid, Uuid, String), Result<RunModel, Unavailable>>,
    /// The tickets of each repository in `running`, which the concurrency limit counts.
    running: BTreeMap<RepoRef, u32>,
    /// The repositories each project reads, by workspace and project.
    projects: BTreeMap<(Uuid, String), Vec<MirrorSpec>>,
}

impl<'s> Tick<'s> {
    fn plan(&self) -> Plan<'s> {
        self.plan.expect("a ticket is advanced under its plan")
    }

    /// The stay of the workspace that holds `repo`, whose tickets are advanced.
    fn stay(&self, repo: &RepoRef) -> Stay {
        *self
            .directory
            .holders
            .get(repo)
            .expect("only the tickets of a held repository are advanced")
    }
}

/// Why a run cannot start now.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NoRun {
    /// The ticket's own budget is spent, or its unit cannot count what the ticket spent: the
    /// ticket needs a human.
    Ticket,
    /// A daily or per-milestone cap is reached: the ticket waits.
    Capped,
    /// The workspace cannot give the run its model: the ticket needs a human, told why.
    Model(Trigger, String),
}

/// The scheduler: exactly one is active at a time.
pub struct Scheduler<F, R, A, L, P, V, C, W> {
    ports: Ports<F, R, A, L, P, V, C, W>,
    config: OperatorConfig,
    memory: Memory,
}

impl<F, R, A, L, P, V, C, W> Scheduler<F, R, A, L, P, V, C, W>
where
    F: Tickets + ChangeRequests + Repositories,
    R: Runner,
    A: ArtifactStore,
    L: EventLog,
    P: Publisher,
    V: Reviewer,
    C: ReleaseCircuit,
    W: Workspaces,
{
    #[must_use]
    pub fn new(ports: Ports<F, R, A, L, P, V, C, W>, config: OperatorConfig) -> Self {
        Self {
            ports,
            config,
            memory: Memory::default(),
        }
    }

    /// Takes the next step of every ticket the snapshot shows, then of every repository's
    /// releases. Each step is read again from the forges, the artifact store and the
    /// workspaces, so a restart resumes where the last instance stopped: a run still alive is
    /// waited on, a run that died with it is resumed, and a publication is done again.
    pub async fn tick(&mut self, snapshot: &Snapshot) {
        self.memory.moves.clear();
        let active = match self.ports.runner.list_active().await {
            Ok(active) => active.into_iter().collect(),
            Err(error) => {
                warn!(%error, "cannot list the active runs, skipping this tick");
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
        let mut tick = Tick {
            snapshot,
            directory: &directory,
            now: snapshot.taken_at,
            active,
            plan: None,
            today: None,
            daily_spent: BTreeMap::new(),
            milestone_spent: BTreeMap::new(),
            models: BTreeMap::new(),
            running: BTreeMap::new(),
            projects: BTreeMap::new(),
        };
        self.cancel_untracked(&tick).await;
        self.report_idle(&directory, snapshot);

        let mut tickets: Vec<_> = snapshot
            .tickets()
            .filter(|t| workable(&directory, &t.issue.ticket.repo).is_some() && self.eligible(t))
            .collect();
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

        self.advance_releases(&mut tick).await;
        self.forget_untracked(snapshot);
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

    async fn advance_releases(&mut self, tick: &mut Tick<'_>) {
        let snapshot = tick.snapshot;
        for observed in &snapshot.repositories {
            if self.config.repository(&observed.repo).is_none() {
                continue;
            }
            let Some((workspace, defaults)) = workable(tick.directory, &observed.repo) else {
                continue;
            };
            let releaser = self.releaser(tick, workspace, defaults).await;
            let repository = self.repository(&observed.repo);
            if let Err(error) = self
                .ports
                .releases
                .advance(
                    repository,
                    &observed.milestones,
                    releaser,
                    snapshot.taken_at,
                    &snapshot.cause,
                )
                .await
            {
                warn!(repo = %observed.repo, %error, "cannot advance the repository's releases");
            }
        }
    }

    /// The defaults' releaser model and per-release budget, for the workspace, or none when
    /// the model cannot run: reported once per workspace.
    async fn releaser(
        &mut self,
        tick: &mut Tick<'_>,
        workspace: &Workspace,
        defaults: &domain::workspace::Defaults,
    ) -> Option<Releaser> {
        let choice = defaults.models.get(&Role::Releaser)?;
        let unit = defaults.budget.unit;
        let refused = match self.model(tick, workspace.id, choice).await {
            Ok(Ok(model)) if unit == Unit::Usd && !model.priced() => unpriced(&model),
            Ok(Ok(model)) => {
                self.memory.reported_releasers.remove(&workspace.id);
                return Some(Releaser {
                    allotment: Allotment {
                        model,
                        budget: defaults.per_release,
                    },
                    workspace: workspace.id,
                });
            }
            Ok(Err(unavailable)) => unavailable.to_string(),
            Err(error) => error.to_string(),
        };
        if self.memory.reported_releasers.insert(workspace.id) {
            warn!(workspace = %workspace.id, reason = %refused, "the releaser cannot run, no release run starts");
        }
        None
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

    /// The repositories of the ticket's project that its workspace reads, resolved once per
    /// tick.
    async fn project_repositories(
        &self,
        tick: &mut Tick<'_>,
        repo: &RepoRef,
    ) -> PortResult<Vec<MirrorSpec>> {
        let project = self.project(repo);
        let workspace = tick.plan().workspace.id;
        let key = (workspace, project.name.clone());
        if let Some(mirrors) = tick.projects.get(&key) {
            return Ok(mirrors.clone());
        }
        let holders = &tick.directory.holders;
        let holds = |repo: &RepoRef| holders.get(repo).is_some_and(|s| s.workspace == workspace);
        let mirrors = workspace::project_repositories(&self.ports.forge, project, holds).await?;
        tick.projects.insert(key, mirrors.clone());
        Ok(mirrors)
    }

    /// The model of the ticket's next run of `role`, and the most it may spend: what is left
    /// of its own budget, and of its budget's daily and per-milestone caps.
    async fn allot(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        role: Role,
    ) -> PortResult<Result<Allotment, NoRun>> {
        let plan = tick.plan();
        let unit = plan.budget.unit;
        let Some(mut budget) = history.remaining(plan.budget).filter(|r| !r.is_spent()) else {
            return Ok(Err(NoRun::Ticket));
        };
        let charge = plan.charge();
        if let Some(limit) = plan.budget.daily {
            let spent = self.spent_today(tick, &charge, unit).await?;
            let left = limit.minus(spent);
            if left.is_spent() {
                let day = tick.now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
                let exceeded = DailyBudgetExceeded {
                    day,
                    profile: charge.profile.clone(),
                    spending: Spending::new(spent, limit),
                };
                self.report_cap(tick, &charge, exceeded.into()).await;
                return Ok(Err(NoRun::Capped));
            }
            budget = budget.min(left);
        }
        if let (Some(limit), Some(milestone)) = (plan.budget.per_milestone, &ticket.issue.milestone)
        {
            let key = (
                charge.clone(),
                ticket.issue.ticket.repo.clone(),
                milestone.title.clone(),
            );
            let spent = if let Some(spent) = tick.milestone_spent.get(&key) {
                *spent
            } else {
                let manifests = self
                    .ports
                    .artifacts
                    .milestone_manifests(&key.1, &key.2)
                    .await?;
                let spent = counted(charged(&manifests, &charge), unit);
                tick.milestone_spent.insert(key.clone(), spent);
                spent
            };
            let left = limit.minus(spent);
            if left.is_spent() {
                let exceeded = MilestoneBudgetExceeded {
                    repository: (&key.1).into(),
                    milestone: key.2.clone(),
                    profile: charge.profile.clone(),
                    spending: Spending::new(spent, limit),
                };
                self.report_cap(tick, &charge, exceeded.into()).await;
                return Ok(Err(NoRun::Capped));
            }
            budget = budget.min(left);
        }
        let Some(choice) = plan.model(role) else {
            let reason = format!("the workspace has no model for the {role:?} role");
            return Ok(Err(NoRun::Model(Trigger::ModelUnavailable, reason)));
        };
        let model = match self.model(tick, plan.workspace.id, choice).await? {
            Ok(model) if unit == Unit::Usd && !model.priced() => {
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
        Ok(Ok(Allotment { model, budget }))
    }

    /// What the runs of `charge` started today spent, in `unit`.
    async fn spent_today(
        &self,
        tick: &mut Tick<'_>,
        charge: &Charge,
        unit: Unit,
    ) -> PortResult<Amount> {
        if let Some(spent) = tick.daily_spent.get(charge) {
            return Ok(*spent);
        }
        let today = if let Some(today) = tick.today.take() {
            today
        } else {
            let midnight = tick
                .now
                .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .start_of_day()
                .map_or(tick.now, |day| day.timestamp());
            self.ports.artifacts.manifests_since(midnight).await?
        };
        let spent = counted(charged(&today, charge), unit);
        debug!(workspace = %charge.workspace, profile = ?charge.profile, %spent, "spent today");
        tick.today = Some(today);
        tick.daily_spent.insert(charge.clone(), spent);
        Ok(spent)
    }

    /// Counts a run's budget in what the caps of `charge` see spent for the rest of the tick.
    fn reserve(tick: &mut Tick<'_>, ticket: &TicketObservation, charge: &Charge, budget: Amount) {
        if let Some(spent) = tick.daily_spent.get_mut(charge) {
            *spent = spent.plus(budget);
        }
        if let Some(milestone) = &ticket.issue.milestone {
            let key = (
                charge.clone(),
                ticket.issue.ticket.repo.clone(),
                milestone.title.clone(),
            );
            if let Some(spent) = tick.milestone_spent.get_mut(&key) {
                *spent = spent.plus(budget);
            }
        }
    }

    /// Reports a spending cap of `charge` once per day or per milestone, which the event's
    /// subject names.
    async fn report_cap(&mut self, tick: &Tick<'_>, charge: &Charge, exceeded: EventKind) {
        let key = format!(
            "{}/{}/{}",
            charge.workspace,
            charge.profile.as_deref().unwrap_or_default(),
            exceeded.subject()
        );
        if !self.memory.reported_caps.insert(key) {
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
fn counted<'m>(runs: impl Iterator<Item = &'m Manifest>, unit: Unit) -> Amount {
    runs.filter_map(|m| m.usage.in_unit(unit))
        .fold(Amount::zero(unit), Amount::plus)
}

/// The runs that counted against `charge`.
fn charged<'m>(runs: &'m [Manifest], charge: &Charge) -> impl Iterator<Item = &'m Manifest> {
    runs.iter()
        .filter(move |m| m.charge.as_ref() == Some(charge))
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
        "the budget counts dollars, and the model `{}` has no price",
        model.id.0
    )
}

/// Whether at least `limit` has passed between `since` and `now`.
fn older_than(now: jiff::Timestamp, since: jiff::Timestamp, limit: Duration) -> bool {
    jiff::SignedDuration::try_from(limit).is_ok_and(|limit| now.duration_since(since) >= limit)
}
