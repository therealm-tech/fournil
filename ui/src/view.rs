//! The index and the forges' snapshot read together, within one workspace: what the
//! handlers build their answers from.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use domain::budget::{Budget, Unit};
use domain::config::{OperatorConfig, ProjectConfig, RepositoryConfig};
use domain::ports::forge::PullRequestState;
use domain::repo::{ForgeDirectory, RepoRef};
use domain::ticket::{DependencyStatus, Issue, IssueNumber, TicketId, TicketState};
use uuid::Uuid;

use crate::forge::ForgeSnapshot;
use crate::index::{EventIndex, LoggedEvent, ReleaseHistory, Run, TicketHistory};

pub struct View<'a> {
    pub config: &'a OperatorConfig,
    pub index: &'a EventIndex,
    /// Read through [`View::live`], which keeps it to the repositories the workspace holds.
    forge: &'a ForgeSnapshot,
    pub scope: &'a Scope,
    pub budgets: &'a Budgets,
    /// Whether the reader sees what agents wrote: transcripts, broker messages, questions and
    /// reasons. A viewer sees codes only.
    pub reads_agents: bool,
    pub directory: ForgeDirectory,
    pub now: jiff::Timestamp,
}

/// The workspace's budgets: its defaults', and each profile's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Budgets {
    pub defaults: Option<Budget>,
    /// Whether the defaults set a model for every role: without, no work starts.
    pub default_models: bool,
    pub profiles: BTreeMap<String, Budget>,
}

impl Budgets {
    /// The profile whose budget `issue`'s runs count against: the one profile a maintainer's
    /// label names. `None` for the defaults, which labels the scheduler refuses fall back to too.
    #[must_use]
    pub fn profile_of(&self, issue: &Issue) -> Option<&str> {
        let mut counted = issue.profile_labels.iter().filter(|label| label.counts());
        match (counted.next(), counted.next()) {
            (Some(label), None) => self
                .profiles
                .get_key_value(&label.name)
                .map(|(name, _)| name.as_str()),
            _ => None,
        }
    }
}

/// The repositories a workspace holds or held, and when: what it reads of each one's history
/// is what happened while it held it, and the runs and broker messages charged to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    /// `None` reads no run or message charged to any workspace.
    workspace: Option<Uuid>,
    stays: BTreeMap<RepoRef, Vec<Stay>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stay {
    from: jiff::Timestamp,
    until: Option<jiff::Timestamp>,
}

impl Scope {
    /// The scope of `workspace`, holding no repository yet.
    #[must_use]
    pub fn of(workspace: Uuid) -> Self {
        Self {
            workspace: Some(workspace),
            stays: BTreeMap::new(),
        }
    }

    /// Adds a stay of `repo`, from `from` until `until`, or still going on.
    pub fn add(&mut self, repo: RepoRef, from: jiff::Timestamp, until: Option<jiff::Timestamp>) {
        self.stays
            .entry(repo)
            .or_default()
            .push(Stay { from, until });
    }

    /// Every repository of the configuration, held since ever: the whole instance.
    #[cfg(test)]
    #[must_use]
    pub fn everything(config: &OperatorConfig) -> Self {
        let mut scope = Self::of(Uuid::nil());
        for repo in config.projects.iter().flat_map(|p| &p.repositories) {
            scope.add(repo.repo(), jiff::Timestamp::MIN, None);
        }
        scope
    }

    /// Whether the workspace held `repo` at some point.
    #[must_use]
    pub fn knows(&self, repo: &RepoRef) -> bool {
        self.stays.contains_key(repo)
    }

    /// Whether the workspace holds `repo` now.
    #[must_use]
    pub fn holds(&self, repo: &RepoRef) -> bool {
        self.stays
            .get(repo)
            .is_some_and(|stays| stays.iter().any(|s| s.until.is_none()))
    }

    /// Whether the workspace held `repo` at `at`.
    #[must_use]
    pub fn covers(&self, repo: &RepoRef, at: jiff::Timestamp) -> bool {
        self.stays.get(repo).is_some_and(|stays| {
            stays
                .iter()
                .any(|s| s.from <= at && s.until.is_none_or(|until| at < until))
        })
    }
}

/// Where a ticket stands: its label while it is tracked, or how it left fournil.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Tracked(TicketState),
    Merged,
    Closed,
    Untracked,
}

impl Standing {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tracked(state) => state.as_str(),
            Self::Merged => "merged",
            Self::Closed => "closed",
            Self::Untracked => "untracked",
        }
    }

    #[must_use]
    pub fn is_over(self) -> bool {
        matches!(self, Self::Merged | Self::Closed)
    }

    #[must_use]
    pub fn needs_a_person(self) -> bool {
        matches!(
            self,
            Self::Tracked(
                TicketState::WaitingUser | TicketState::NeedsHuman | TicketState::AwaitingMerge
            )
        )
    }
}

/// What runs spent, and whether that is all of it: the dollars of the runs with a price and
/// the tokens of all, never added up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spent {
    pub usd: f64,
    pub tokens: u64,
    /// The runs whose model has no price, which `usd` leaves out.
    pub unpriced: u32,
    pub complete: bool,
    pub runs: u32,
}

impl Default for Spent {
    fn default() -> Self {
        Self {
            usd: 0.0,
            tokens: 0,
            unpriced: 0,
            complete: true,
            runs: 0,
        }
    }
}

impl Spent {
    pub fn add(&mut self, run: &Run) {
        let cost = run.cost();
        match cost.usd {
            Some(usd) => self.usd += usd,
            None => self.unpriced += 1,
        }
        self.tokens = self.tokens.saturating_add(cost.tokens);
        self.complete &= cost.complete;
        self.runs += 1;
    }

    /// How much it spent in `unit`, for sorting: the dollars leave out the runs with no price.
    #[must_use]
    pub fn in_unit(&self, unit: Unit) -> f64 {
        match unit {
            Unit::Usd => self.usd,
            // Sorting only: a total past 2^53 tokens loses its last digits.
            #[allow(clippy::cast_precision_loss)]
            Unit::Tokens => self.tokens as f64,
        }
    }

    pub fn of<'r>(runs: impl IntoIterator<Item = &'r Run>) -> Self {
        let mut spent = Self::default();
        for run in runs {
            spent.add(run);
        }
        spent
    }
}

/// A repository's id in the API: `<forge>:<path>`, as fournil names it everywhere.
#[must_use]
pub fn repository_id(repo: &RepoRef) -> String {
    repo.to_string()
}

/// Where the forge shows `repo`.
#[must_use]
pub fn repository_url(config: &OperatorConfig, repo: &RepoRef) -> String {
    config
        .forges
        .get(&repo.forge)
        .map_or_else(String::new, |f| {
            format!("{}/{}", f.web_url().trim_end_matches('/'), repo.path)
        })
}

#[must_use]
pub fn parse_repository_id(id: &str) -> Option<RepoRef> {
    let (forge, path) = id.split_once(':')?;
    (!forge.is_empty() && !path.is_empty()).then(|| RepoRef::new(forge, path))
}

/// A ticket's id in the API: `<forge>:<path>#<issue>`.
#[must_use]
pub fn ticket_id(ticket: &TicketId) -> String {
    ticket.to_string()
}

#[must_use]
pub fn parse_ticket_id(id: &str) -> Option<TicketId> {
    let (repo, issue) = id.rsplit_once('#')?;
    Some(TicketId {
        repo: parse_repository_id(repo)?,
        issue: IssueNumber(issue.parse().ok()?),
    })
}

/// The values of a comma-separated filter, or `None` when it is unset.
#[must_use]
pub fn list(filter: Option<&str>) -> Option<BTreeSet<&str>> {
    filter.map(|f| {
        f.split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .collect()
    })
}

impl<'a> View<'a> {
    #[must_use]
    pub fn new(
        config: &'a OperatorConfig,
        index: &'a EventIndex,
        forge: &'a ForgeSnapshot,
        scope: &'a Scope,
        budgets: &'a Budgets,
    ) -> Self {
        Self {
            config,
            index,
            forge,
            scope,
            budgets,
            reads_agents: true,
            directory: config.forge_directory(),
            now: jiff::Timestamp::now(),
        }
    }

    /// A managed repository the workspace holds or held.
    #[must_use]
    pub fn repository(&self, repo: &RepoRef) -> Option<&'a RepositoryConfig> {
        self.config
            .repository(repo)
            .filter(|_| self.scope.knows(repo))
    }

    /// The managed repositories the workspace holds now.
    pub fn held(&self) -> impl Iterator<Item = &'a RepositoryConfig> {
        self.config
            .projects
            .iter()
            .flat_map(|p| &p.repositories)
            .filter(|r| self.scope.holds(&r.repo()))
    }

    /// Whether what happened to `repo` at `at` is the workspace's to read.
    #[must_use]
    pub fn covers(&self, repo: &RepoRef, at: jiff::Timestamp) -> bool {
        self.repository(repo).is_some() && self.scope.covers(repo, at)
    }

    /// Whether a run or a broker message on `repo` at `at` is the workspace's to read: the
    /// workspace it was charged to, when it names one, reads it, and no other does.
    #[must_use]
    pub fn attributes(&self, repo: &RepoRef, at: jiff::Timestamp, charged: Option<Uuid>) -> bool {
        match charged {
            Some(workspace) => {
                self.repository(repo).is_some() && self.scope.workspace == Some(workspace)
            }
            None => self.covers(repo, at),
        }
    }

    /// The forges' snapshot, for what they say of `repo` now: only while the workspace holds
    /// it. Of a repository it no longer holds, it reads the log alone, inside its stays.
    #[must_use]
    pub fn live(&self, repo: &RepoRef) -> Option<&'a ForgeSnapshot> {
        (self.config.repository(repo).is_some() && self.scope.holds(repo)).then_some(self.forge)
    }

    /// The open issues the forges track in the repositories the workspace holds.
    pub fn tracked(&self) -> impl Iterator<Item = &'a Issue> {
        self.forge
            .tracked()
            .filter(|i| self.live(&i.ticket.repo).is_some())
    }

    /// The projects of the repositories the workspace holds or held.
    pub fn projects(&self) -> impl Iterator<Item = &'a ProjectConfig> {
        self.config
            .projects
            .iter()
            .filter(|p| self.repositories_of(p).next().is_some())
    }

    /// The repositories of `project` the workspace holds or held.
    pub fn repositories_of(&self, project: &'a ProjectConfig) -> impl Iterator<Item = RepoRef> {
        project
            .repositories
            .iter()
            .map(RepositoryConfig::repo)
            .filter(|r| self.scope.knows(r))
    }

    #[must_use]
    pub fn project_of(&self, repo: &RepoRef) -> Option<&'a ProjectConfig> {
        self.config.project_of(repo)
    }

    #[must_use]
    pub fn repository_url(&self, repo: &RepoRef) -> String {
        repository_url(self.config, repo)
    }

    #[must_use]
    pub fn ticket_url(&self, ticket: &TicketId) -> String {
        self.directory.issue_url(ticket).unwrap_or_default()
    }

    /// The tickets the workspace shows: those the log names inside its stays, and those the
    /// forges track in the repositories it holds.
    #[must_use]
    pub fn tickets(&self) -> BTreeSet<&'a TicketId> {
        let logged = self
            .index
            .tickets()
            .map(|(t, _)| t)
            .filter(|t| self.logged_within(t));
        let tracked = self.tracked().map(|i| &i.ticket);
        logged.chain(tracked).collect()
    }

    /// The profile whose budget the ticket counts against, `None` for the defaults: its label's
    /// while it is tracked, its latest run's once it is not.
    #[must_use]
    pub fn profile_of(&self, ticket: &TicketId) -> Option<&'a str> {
        match self.live(&ticket.repo).and_then(|f| f.issue(ticket)) {
            Some(issue) => self.budgets.profile_of(issue),
            None => self.runs_of(ticket).last()?.profile.as_deref(),
        }
    }

    /// The budget of the ticket's profile; `None` when the workspace has no defaults, or no
    /// longer has the profile a closed ticket ran under.
    #[must_use]
    pub fn budget_of(&self, ticket: &TicketId) -> Option<&'a Budget> {
        match self.profile_of(ticket) {
            Some(profile) => self.budgets.profiles.get(profile),
            None => self.budgets.defaults.as_ref(),
        }
    }

    #[must_use]
    pub fn shows_ticket(&self, ticket: &TicketId) -> bool {
        self.logged_within(ticket)
            || self
                .live(&ticket.repo)
                .and_then(|f| f.issue(ticket))
                .is_some()
    }

    fn logged_within(&self, ticket: &TicketId) -> bool {
        self.index
            .ticket_events(ticket)
            .any(|e| self.covers(&ticket.repo, e.time))
    }

    /// What the log says of the ticket inside the workspace's stays; `None` when nothing
    /// happened to it there.
    /// The issue's title: the forge's while the workspace reads it live, else the one its latest
    /// run inside the workspace's stays started with, so that a ticket closed before a restart
    /// keeps it.
    #[must_use]
    pub fn title_of(&self, ticket: &TicketId) -> Option<Cow<'a, str>> {
        if let Some(title) = self.live(&ticket.repo).and_then(|f| f.title(ticket)) {
            return Some(Cow::Borrowed(title));
        }
        match self.history(ticket)? {
            Cow::Borrowed(history) => history.title.as_deref().map(Cow::Borrowed),
            Cow::Owned(history) => history.title.map(Cow::Owned),
        }
    }

    #[must_use]
    pub fn history(&self, ticket: &TicketId) -> Option<Cow<'a, TicketHistory>> {
        within(
            self.index.ticket(ticket)?,
            &self.index.ticket_events(ticket),
            |e| self.covers(&ticket.repo, e.time),
            TicketHistory::apply,
        )
    }

    /// What the log says of the release `version` of `repo` inside the workspace's stays.
    #[must_use]
    pub fn release(&self, repo: &RepoRef, version: &str) -> Option<Cow<'a, ReleaseHistory>> {
        within(
            self.index.release(repo, version)?,
            &self.index.release_events(repo, version),
            |e| self.covers(repo, e.time),
            ReleaseHistory::apply,
        )
    }

    /// When the log says `repo` closed `milestone`, if it was inside the workspace's stays.
    #[must_use]
    pub fn milestone_closed_at(&self, repo: &RepoRef, milestone: &str) -> Option<jiff::Timestamp> {
        self.index
            .milestone_closed_at(repo, milestone)
            .filter(|at| self.covers(repo, *at))
    }

    #[must_use]
    pub fn standing(&self, ticket: &TicketId) -> Standing {
        if let Some(forge) = self.live(&ticket.repo) {
            if let Some(issue) = forge.issue(ticket) {
                return Standing::Tracked(issue.state);
            }
            match forge.status(ticket) {
                Some(DependencyStatus::Merged) => return Standing::Merged,
                Some(DependencyStatus::Closed | DependencyStatus::NotPlanned) => {
                    return Standing::Closed;
                }
                Some(DependencyStatus::Open) => return Standing::Untracked,
                None => {}
            }
            if forge
                .pull_request(ticket)
                .is_some_and(|pr| pr.state == PullRequestState::Merged)
            {
                return Standing::Merged;
            }
        }
        let history = self.history(ticket);
        match history.as_deref().and_then(|h| h.state.as_ref()) {
            Some(change) => match &change.to {
                Some(state) => state.parse().map_or(Standing::Untracked, Standing::Tracked),
                None if change.trigger.as_deref() == Some("issue_closed") => Standing::Closed,
                None => Standing::Untracked,
            },
            None => Standing::Untracked,
        }
    }

    /// When the ticket entered where it stands, as the log recorded it.
    #[must_use]
    pub fn since(&self, ticket: &TicketId, standing: Standing) -> Option<jiff::Timestamp> {
        let history = self.history(ticket)?;
        let change = history.state.as_ref()?;
        let matches = match standing {
            Standing::Tracked(state) => change.to.as_deref() == Some(state.as_str()),
            _ => change.to.is_none(),
        };
        matches.then_some(change.at)
    }

    #[must_use]
    pub fn milestone_of(&self, ticket: &TicketId) -> Option<Cow<'a, str>> {
        if let Some(forge) = self.live(&ticket.repo) {
            if let Some(issue) = forge.issue(ticket) {
                return issue
                    .milestone
                    .as_ref()
                    .map(|m| Cow::Borrowed(m.title.as_str()));
            }
            if let Some(milestone) = forge.milestone_of(ticket) {
                return Some(Cow::Borrowed(milestone));
            }
        }
        match self.history(ticket)? {
            Cow::Borrowed(history) => history.milestone.as_deref().map(Cow::Borrowed),
            Cow::Owned(history) => history.milestone.map(Cow::Owned),
        }
    }

    /// The milestone a run counts toward: the one its end recorded, or its ticket's.
    #[must_use]
    pub fn milestone_of_run(&self, run: &'a Run) -> Option<Cow<'a, str>> {
        match run.ended.as_ref().and_then(|e| e.milestone.as_deref()) {
            Some(milestone) => Some(Cow::Borrowed(milestone)),
            None => self.milestone_of(run.ticket.as_ref()?),
        }
    }

    /// Every run charged to the workspace, and of those that name none, every run of a
    /// repository the workspace held when the run started.
    pub fn runs(&self) -> impl Iterator<Item = &'a Run> {
        self.index.runs().filter(|r| self.shows_run(r))
    }

    #[must_use]
    pub fn shows_run(&self, run: &Run) -> bool {
        run.repository
            .as_ref()
            .is_some_and(|repo| self.attributes(repo, run.started_at, run.workspace))
    }

    /// The ticket's runs the workspace reads, in the order they started.
    #[must_use]
    pub fn runs_of(&self, ticket: &TicketId) -> Vec<&'a Run> {
        let Some(history) = self.index.ticket(ticket) else {
            return Vec::new();
        };
        let mut runs: Vec<_> = history
            .runs
            .iter()
            .filter_map(|id| self.index.run(id))
            .filter(|r| self.shows_run(r))
            .collect();
        runs.sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
        runs
    }

    /// The runs of the ticket's current start: since `fournil::ready` was last applied.
    #[must_use]
    pub fn current_runs_of(&self, ticket: &TicketId) -> Vec<&'a Run> {
        let ready_at = self
            .live(&ticket.repo)
            .and_then(|f| f.issue(ticket))
            .and_then(|i| i.ready_at);
        self.runs_of(ticket)
            .into_iter()
            .filter(|r| ready_at.is_none_or(|at| r.started_at >= at))
            .collect()
    }
}

/// `whole`, the history every event of `events` makes, as the ones `covered` make it: `None`
/// when it covers none of them.
fn within<'e, H: Clone + Default>(
    whole: &'e H,
    events: &(impl Iterator<Item = &'e LoggedEvent> + Clone),
    covered: impl Fn(&LoggedEvent) -> bool,
    apply: impl Fn(&mut H, &LoggedEvent),
) -> Option<Cow<'e, H>> {
    let mut inside = events.clone().filter(|e| covered(e)).peekable();
    inside.peek()?;
    if events.clone().all(&covered) {
        return Some(Cow::Borrowed(whole));
    }
    let mut history = H::default();
    for event in inside {
        apply(&mut history, event);
    }
    Some(Cow::Owned(history))
}

/// How many attempts the author runs made, as the scheduler counts them.
#[must_use]
pub fn attempts(runs: &[&Run]) -> u32 {
    let mut attempts = 0;
    let mut previous: Option<&Run> = None;
    for run in runs.iter().filter(|r| r.role == "author") {
        if previous.is_none_or(Run::ends_an_attempt) {
            attempts += 1;
        }
        previous = Some(run);
    }
    attempts
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::index::LoggedEvent;
    use crate::testing::{about, config, event};

    fn acme() -> Uuid {
        Uuid::from_u128(0xac)
    }

    fn beta() -> Uuid {
        Uuid::from_u128(0xbe)
    }

    fn at(hour: i64) -> jiff::Timestamp {
        "2026-12-13T00:00:00Z".parse::<jiff::Timestamp>().unwrap()
            + jiff::SignedDuration::from_hours(hour)
    }

    /// `acme` held `acme/shop` until 2h, `beta` from then on.
    fn scope_of(workspace: Uuid) -> Scope {
        let mut scope = Scope::of(workspace);
        let shop = RepoRef::new("github", "acme/shop");
        if workspace == acme() {
            scope.add(shop, at(0), Some(at(2)));
        } else {
            scope.add(shop, at(2), None);
        }
        scope
    }

    /// A run charged to `acme`, started at 3h, inside `beta`'s stay.
    fn charged_to_acme_after_the_move() -> LoggedEvent {
        event(
            "e1",
            "run.started",
            &at(3).to_string(),
            &about(
                "acme/shop",
                1,
                &json!({"workspaceId": acme(), "runId": "r1", "role": "author", "model": "m", "base": "b", "resumedSession": null}),
            ),
        )
    }

    fn shows_run_to(workspace: Uuid) -> bool {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let mut index = EventIndex::default();
        index.extend(vec![charged_to_acme_after_the_move()], at(4));
        let forge = ForgeSnapshot::default();
        let scope = scope_of(workspace);
        let budgets = Budgets::default();
        let view = View::new(&config, &index, &forge, &scope, &budgets);
        view.runs().any(|r| r.id == "r1")
    }

    #[test]
    fn shows_a_run_to_the_workspace_it_was_charged_to_outside_its_stays() {
        let shown = shows_run_to(acme());

        assert!(shown);
    }

    #[test]
    fn hides_a_run_charged_to_another_workspace_inside_its_own_stay() {
        let shown = shows_run_to(beta());

        assert!(!shown);
    }
}
