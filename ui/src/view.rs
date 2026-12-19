//! The index and the forges' snapshot read together, as one caller may see them: what the
//! handlers build their answers from.

use std::collections::{BTreeSet, HashMap};

use domain::budget::Unit;
use domain::config::{OperatorConfig, ProjectConfig, RepositoryConfig};
use domain::ports::forge::PullRequestState;
use domain::repo::{ForgeDirectory, RepoRef};
use domain::ticket::{DependencyStatus, IssueNumber, TicketId, TicketState};

use crate::access::Viewer;
use crate::forge::ForgeSnapshot;
use crate::index::{EventIndex, Run, TicketHistory};

pub struct View<'a> {
    pub config: &'a OperatorConfig,
    pub index: &'a EventIndex,
    pub forge: &'a ForgeSnapshot,
    mirrors: &'a HashMap<String, Vec<RepoRef>>,
    pub viewer: &'a Viewer,
    pub directory: ForgeDirectory,
    pub now: jiff::Timestamp,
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
        mirrors: &'a HashMap<String, Vec<RepoRef>>,
        viewer: &'a Viewer,
    ) -> Self {
        Self {
            config,
            index,
            forge,
            mirrors,
            viewer,
            directory: config.forge_directory(),
            now: jiff::Timestamp::now(),
        }
    }

    /// Whether the viewer may see what the agent of `run`, which works on `target`, wrote:
    /// its transcript and its messages. Its agent read more than its target, so the viewer
    /// must read every repository it could read; a run whose mirrors are not known shows
    /// none of it.
    #[must_use]
    pub fn shows_work(&self, run: &str, target: &RepoRef) -> bool {
        self.viewer.reads_everything()
            || (self.viewer.can_read(target)
                && self
                    .mirrors
                    .get(run)
                    .is_some_and(|m| m.iter().all(|r| self.viewer.can_read_mirror(r))))
    }

    /// A managed repository the caller can read.
    #[must_use]
    pub fn repository(&self, repo: &RepoRef) -> Option<&'a RepositoryConfig> {
        self.config
            .repository(repo)
            .filter(|_| self.viewer.can_read(repo))
    }

    #[must_use]
    pub fn project_of(&self, repo: &RepoRef) -> Option<&'a ProjectConfig> {
        self.config.project_of(repo)
    }

    /// The managed repositories of `project` the caller can read.
    pub fn repositories_of(&self, project: &'a ProjectConfig) -> impl Iterator<Item = RepoRef> {
        project
            .repositories
            .iter()
            .map(RepositoryConfig::repo)
            .filter(|r| self.viewer.can_read(r))
    }

    #[must_use]
    pub fn repository_url(&self, repo: &RepoRef) -> String {
        self.config
            .forges
            .get(&repo.forge)
            .map_or_else(String::new, |f| {
                format!("{}/{}", f.web_url().trim_end_matches('/'), repo.path)
            })
    }

    #[must_use]
    pub fn ticket_url(&self, ticket: &TicketId) -> String {
        self.directory.issue_url(ticket).unwrap_or_default()
    }

    /// Every ticket of a managed repository the caller can read, from the log or the forge.
    #[must_use]
    pub fn tickets(&self) -> BTreeSet<&'a TicketId> {
        let logged = self.index.tickets().map(|(t, _)| t);
        let tracked = self.forge.tracked().map(|i| &i.ticket);
        logged
            .chain(tracked)
            .filter(|t| self.repository(&t.repo).is_some())
            .collect()
    }

    #[must_use]
    pub fn history(&self, ticket: &TicketId) -> Option<&'a TicketHistory> {
        self.index.ticket(ticket)
    }

    #[must_use]
    pub fn standing(&self, ticket: &TicketId) -> Standing {
        if let Some(issue) = self.forge.issue(ticket) {
            return Standing::Tracked(issue.state);
        }
        match self.forge.status(ticket) {
            Some(DependencyStatus::Merged) => return Standing::Merged,
            Some(DependencyStatus::Closed | DependencyStatus::NotPlanned) => {
                return Standing::Closed;
            }
            Some(DependencyStatus::Open) => return Standing::Untracked,
            None => {}
        }
        if self
            .forge
            .pull_request(ticket)
            .is_some_and(|pr| pr.state == PullRequestState::Merged)
        {
            return Standing::Merged;
        }
        match self.history(ticket).and_then(|h| h.state.as_ref()) {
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
        let change = self.history(ticket)?.state.as_ref()?;
        let matches = match standing {
            Standing::Tracked(state) => change.to.as_deref() == Some(state.as_str()),
            _ => change.to.is_none(),
        };
        matches.then_some(change.at)
    }

    #[must_use]
    pub fn milestone_of(&self, ticket: &TicketId) -> Option<&'a str> {
        if let Some(issue) = self.forge.issue(ticket) {
            return issue.milestone.as_ref().map(|m| m.title.as_str());
        }
        self.forge
            .milestone_of(ticket)
            .or_else(|| self.history(ticket)?.milestone.as_deref())
    }

    /// The milestone a run counts toward: the one its end recorded, or its ticket's.
    #[must_use]
    pub fn milestone_of_run(&self, run: &'a Run) -> Option<&'a str> {
        run.ended
            .as_ref()
            .and_then(|e| e.milestone.as_deref())
            .or_else(|| self.milestone_of(run.ticket.as_ref()?))
    }

    /// Every run of a managed repository the caller can read.
    pub fn runs(&self) -> impl Iterator<Item = &'a Run> {
        self.index.runs().filter(|r| {
            r.repository
                .as_ref()
                .is_some_and(|repo| self.repository(repo).is_some())
        })
    }

    /// The ticket's runs, in the order they started.
    #[must_use]
    pub fn runs_of(&self, ticket: &TicketId) -> Vec<&'a Run> {
        let mut runs: Vec<_> = self
            .history(ticket)
            .into_iter()
            .flat_map(|h| &h.runs)
            .filter_map(|id| self.index.run(id))
            .collect();
        runs.sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
        runs
    }

    /// The runs of the ticket's current start: since `fournil::ready` was last applied.
    #[must_use]
    pub fn current_runs_of(&self, ticket: &TicketId) -> Vec<&'a Run> {
        let ready_at = self.forge.issue(ticket).and_then(|i| i.ready_at);
        self.runs_of(ticket)
            .into_iter()
            .filter(|r| ready_at.is_none_or(|at| r.started_at >= at))
            .collect()
    }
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
