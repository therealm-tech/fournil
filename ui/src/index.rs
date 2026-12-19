//! The event log, indexed in memory: every event once, and per run, ticket and message what
//! the API answers from. Built at start-up, then fed the lines the log gains.

mod event;
mod follow;

use std::collections::{BTreeMap, HashMap};

use domain::repo::RepoRef;
use domain::ticket::TicketId;
use serde_json::Value;

pub use event::LoggedEvent;
pub use follow::{Gained, LogFile};

const TICKET_OBSERVED: &str = "tech.therealm.fournil.ticket.observed";
const TICKET_MOVED: &str = "tech.therealm.fournil.ticket.moved";
const TICKET_ESCALATED: &str = "tech.therealm.fournil.ticket.escalated";
const TICKET_BUDGET_EXCEEDED: &str = "tech.therealm.fournil.ticket_budget.exceeded";
const RUN_STARTED: &str = "tech.therealm.fournil.run.started";
const RUN_ENDED: &str = "tech.therealm.fournil.run.ended";
const QUESTIONS_POSTED: &str = "tech.therealm.fournil.questions.posted";
const BRANCH_PUSHED: &str = "tech.therealm.fournil.branch.pushed";
const PULL_REQUEST_OPENED: &str = "tech.therealm.fournil.pull_request.opened";
const MILESTONE_CLOSED: &str = "tech.therealm.fournil.milestone.closed";
const MILESTONE_STUCK: &str = "tech.therealm.fournil.milestone.stuck";
const RELEASE_PULL_REQUEST_OPENED: &str = "tech.therealm.fournil.release_pull_request.opened";
const RELEASE_PUBLISHED: &str = "tech.therealm.fournil.release.published";
pub const MESSAGE_POSTED: &str = "tech.therealm.fournil.message.posted";
const MESSAGE_READ: &str = "tech.therealm.fournil.message.read";

/// The role of a run that makes a release commit: it has no ticket, and its end names the
/// version it releases where a ticket run names its milestone.
pub const RELEASER: &str = "releaser";

/// The states in which a person must act on the ticket.
const STATES_NEEDING_A_PERSON: &[&str] = &["waiting-user", "needs-human", "awaiting-merge"];

#[derive(Debug, Default)]
pub struct EventIndex {
    events: Vec<LoggedEvent>,
    positions: HashMap<String, usize>,
    runs: HashMap<String, Run>,
    tickets: BTreeMap<TicketId, TicketHistory>,
    /// The positions of the events about each ticket.
    ticket_events: HashMap<TicketId, Vec<usize>>,
    /// The positions of the `message.posted` events.
    messages: Vec<usize>,
    reads: HashMap<String, Vec<MessageRead>>,
    milestones_closed: HashMap<(RepoRef, String), jiff::Timestamp>,
    releases: BTreeMap<(RepoRef, String), ReleaseHistory>,
    /// The positions of the events about each release.
    release_events: HashMap<(RepoRef, String), Vec<usize>>,
    indexed_at: Option<jiff::Timestamp>,
}

/// A run, from its `run.started` and its latest `run.ended`.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub id: String,
    pub ticket: Option<TicketId>,
    pub repository: Option<RepoRef>,
    pub role: String,
    pub model: Option<String>,
    pub base: Option<String>,
    pub resumed_session: Option<String>,
    /// The workspace the run was charged to, or whose releaser it ran; `None` for a run whose
    /// events name none.
    pub workspace: Option<uuid::Uuid>,
    pub started_at: jiff::Timestamp,
    pub ended: Option<RunEnded>,
    /// The version a `releaser` run makes the release commit of.
    pub release_version: Option<String>,
    /// The profile whose budget it counts against, `None` for the workspace defaults.
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunEnded {
    pub end: String,
    pub outcome: Option<String>,
    /// `None` when its model has no price.
    pub cost_usd: Option<f64>,
    pub tokens: u64,
    pub cost_complete: bool,
    pub ended_at: Option<jiff::Timestamp>,
    pub milestone: Option<String>,
}

/// What a run spent: its tokens, and their cost unless its model has no price.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunCost {
    pub usd: Option<f64>,
    pub tokens: u64,
    pub complete: bool,
}

impl Run {
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.ended.is_none()
    }

    /// What it spent, and whether that is all of it.
    #[must_use]
    pub fn cost(&self) -> RunCost {
        self.ended.as_ref().map_or(
            RunCost {
                usd: Some(0.0),
                tokens: 0,
                complete: false,
            },
            |e| RunCost {
                usd: e.cost_usd,
                tokens: e.tokens,
                complete: e.cost_complete,
            },
        )
    }

    /// Whether the next author run of its ticket is a new attempt, as the scheduler counts
    /// them: after commits, a failure or a crash, not after questions or a stop of fournil.
    #[must_use]
    pub fn ends_an_attempt(&self) -> bool {
        self.ended.as_ref().is_some_and(|e| {
            e.end == "crashed"
                || (e.end == "finished"
                    && matches!(e.outcome.as_deref(), Some("done" | "failed" | "flaky")))
        })
    }
}

/// What the log says of one ticket.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TicketHistory {
    /// The state its latest `ticket.observed` or `ticket.moved` left it in.
    pub state: Option<StateChange>,
    pub questions: Option<(Vec<String>, jiff::Timestamp)>,
    pub escalation: Option<String>,
    pub branch: Option<String>,
    pub pull_request: Option<u64>,
    pub milestone: Option<String>,
    pub needed_a_person: bool,
    /// Its runs, in the order they started.
    pub runs: Vec<String>,
    /// The issue's title as its latest `run.started` gave it.
    pub title: Option<String>,
    pub last_event_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StateChange {
    /// `None` when the scheduler let the ticket go.
    pub to: Option<String>,
    pub trigger: Option<String>,
    pub at: jiff::Timestamp,
}

/// What the log says of the release of one version of one repository, or of the milestone of
/// that title.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReleaseHistory {
    pub pull_request: Option<ReleasePullRequest>,
    pub published: Option<Published>,
    /// Why it was last reported stuck, and when.
    pub stuck: Option<(String, jiff::Timestamp)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReleasePullRequest {
    pub number: u64,
    pub url: String,
    /// `None` when the event does not say.
    pub note: Option<NoteSource>,
    pub opened_at: jiff::Timestamp,
}

/// How the publisher wrote the note it opened the release pull request with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteSource {
    Releaser,
    /// The pull requests by title, with why the releaser's note was set aside.
    Titles(Option<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Published {
    pub url: String,
    pub at: jiff::Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MessageRead {
    pub ticket: TicketId,
    pub run_id: String,
    pub role: String,
    pub at: jiff::Timestamp,
}

impl TicketHistory {
    /// Adds an event about the ticket, after those it went through.
    pub fn apply(&mut self, event: &LoggedEvent) {
        self.last_event_at = Some(event.time);
        let change = |to: Option<&str>, trigger: Option<&str>| StateChange {
            to: to.map(str::to_owned),
            trigger: trigger.map(str::to_owned),
            at: event.time,
        };
        match event.kind.as_str() {
            TICKET_OBSERVED => self.state = Some(change(event.text("state"), None)),
            TICKET_MOVED => {
                self.state = Some(change(event.text("to"), event.text("trigger")));
            }
            TICKET_ESCALATED => {
                self.escalation = event.text("reason").map(str::to_owned);
                self.needed_a_person = true;
            }
            TICKET_BUDGET_EXCEEDED => self.needed_a_person = true,
            QUESTIONS_POSTED => {
                let questions = event
                    .data
                    .get("questions")
                    .and_then(Value::as_array)
                    .map(|q| q.iter().filter_map(Value::as_str).map(str::to_owned))
                    .into_iter()
                    .flatten()
                    .collect();
                self.questions = Some((questions, event.time));
                self.needed_a_person = true;
            }
            BRANCH_PUSHED => self.branch = event.text("branch").map(str::to_owned),
            PULL_REQUEST_OPENED => {
                self.pull_request = event.data.get("pullRequest").and_then(Value::as_u64);
            }
            RUN_STARTED => {
                if let Some(run) = &event.run_id
                    && !self.runs.contains(run)
                {
                    self.runs.push(run.clone());
                }
                if let Some(title) = event.text("title") {
                    self.title = Some(title.to_owned());
                }
            }
            RUN_ENDED | MESSAGE_POSTED => {
                if let Some(milestone) = event.text("milestone") {
                    self.milestone = Some(milestone.to_owned());
                }
                if let Some(run) = &event.run_id
                    && event.kind == RUN_ENDED
                    && !self.runs.contains(run)
                {
                    self.runs.push(run.clone());
                }
            }
            _ => {}
        }
        if self
            .state
            .as_ref()
            .and_then(|s| s.to.as_deref())
            .is_some_and(|s| STATES_NEEDING_A_PERSON.contains(&s))
        {
            self.needed_a_person = true;
        }
    }
}

impl ReleaseHistory {
    /// Adds an event about the release, after those it went through.
    pub fn apply(&mut self, event: &LoggedEvent) {
        let text = |field: &str| event.text(field).map(str::to_owned);
        match event.kind.as_str() {
            MILESTONE_STUCK => {
                self.stuck = Some((text("reason").unwrap_or_default(), event.time));
            }
            RELEASE_PULL_REQUEST_OPENED => {
                let note = event.data.get("note");
                let field = |name: &str| note.and_then(|n| n.get(name)).and_then(Value::as_str);
                self.pull_request = Some(ReleasePullRequest {
                    number: event
                        .data
                        .get("pullRequest")
                        .and_then(Value::as_u64)
                        .unwrap_or_default(),
                    url: text("url").unwrap_or_default(),
                    note: match field("source") {
                        Some("releaser") => Some(NoteSource::Releaser),
                        Some("titles") => {
                            Some(NoteSource::Titles(field("reason").map(str::to_owned)))
                        }
                        _ => None,
                    },
                    opened_at: event.time,
                });
            }
            _ => {
                self.published = Some(Published {
                    url: text("url").unwrap_or_default(),
                    at: event.time,
                });
            }
        }
    }
}

/// The release an event is about: its repository and version, or milestone.
fn release_key(event: &LoggedEvent) -> Option<(RepoRef, String)> {
    let version = event.text("version").or_else(|| event.text("milestone"))?;
    Some((event.repository.clone()?, version.to_owned()))
}

impl EventIndex {
    /// Adds the events the log gained, in the order it stored them. An id already indexed is
    /// skipped.
    pub fn extend(&mut self, events: Vec<LoggedEvent>, at: jiff::Timestamp) {
        for event in events {
            if self.positions.contains_key(&event.id) {
                tracing::debug!(event_id = event.id, "skipping an event indexed already");
                continue;
            }
            let position = self.events.len();
            self.apply(position, &event);
            self.positions.insert(event.id.clone(), position);
            self.events.push(event);
        }
        self.indexed_at = Some(at);
    }

    /// Records that the log was read up to now, even when it gained nothing.
    pub fn touch(&mut self, at: jiff::Timestamp) {
        self.indexed_at = Some(at);
    }

    fn apply(&mut self, position: usize, event: &LoggedEvent) {
        if let Some(ticket) = event.ticket() {
            self.tickets.entry(ticket.clone()).or_default().apply(event);
            self.ticket_events.entry(ticket).or_default().push(position);
        }
        match event.kind.as_str() {
            RUN_STARTED => self.run_started(event),
            RUN_ENDED => self.run_ended(event),
            MESSAGE_POSTED => self.messages.push(position),
            MESSAGE_READ => self.message_read(event),
            MILESTONE_CLOSED => {
                if let (Some(repo), Some(milestone)) = (&event.repository, event.text("milestone"))
                {
                    self.milestones_closed
                        .insert((repo.clone(), milestone.to_owned()), event.time);
                }
            }
            MILESTONE_STUCK | RELEASE_PULL_REQUEST_OPENED | RELEASE_PUBLISHED => {
                if let Some(key) = release_key(event) {
                    self.releases.entry(key.clone()).or_default().apply(event);
                    self.release_events.entry(key).or_default().push(position);
                }
            }
            _ => {}
        }
    }

    fn run_started(&mut self, event: &LoggedEvent) {
        let Some(id) = &event.run_id else { return };
        let text = |field: &str| event.text(field).map(str::to_owned);
        let run = self.runs.entry(id.clone()).or_insert_with(|| Run {
            id: id.clone(),
            ticket: event.ticket(),
            repository: event.repository.clone(),
            role: String::new(),
            model: None,
            base: None,
            resumed_session: None,
            workspace: event.workspace,
            started_at: event.time,
            ended: None,
            release_version: None,
            profile: None,
        });
        run.role = text("role").unwrap_or_default();
        run.model = text("model");
        run.base = text("base");
        run.resumed_session = text("resumedSession");
        run.workspace = event.workspace.or(run.workspace);
        run.profile = text("profile");
        run.started_at = event.time;
    }

    /// The scheduler may record the end of a run twice across restarts: the last one wins.
    fn run_ended(&mut self, event: &LoggedEvent) {
        let Some(id) = &event.run_id else { return };
        let text = |field: &str| event.text(field).map(str::to_owned);
        let ended = RunEnded {
            end: text("end").unwrap_or_default(),
            outcome: text("outcome"),
            cost_usd: event.data.get("costUsd").and_then(Value::as_f64),
            tokens: event
                .data
                .get("tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cost_complete: event
                .data
                .get("costComplete")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            ended_at: event.timestamp("endedAt"),
            milestone: text("milestone"),
        };
        let run = self.runs.entry(id.clone()).or_insert_with(|| Run {
            id: id.clone(),
            ticket: event.ticket(),
            repository: event.repository.clone(),
            role: text("role").unwrap_or_default(),
            model: None,
            base: None,
            resumed_session: None,
            workspace: event.workspace,
            started_at: event.timestamp("startedAt").unwrap_or(event.time),
            ended: None,
            release_version: None,
            profile: None,
        });
        if run.role == RELEASER {
            run.release_version.clone_from(&ended.milestone);
        }
        run.ended = Some(ended);
    }

    fn message_read(&mut self, event: &LoggedEvent) {
        let (Some(ticket), Some(run_id)) = (event.ticket(), &event.run_id) else {
            return;
        };
        let ids = event
            .data
            .get("messageIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        for id in ids {
            self.reads
                .entry(id.to_owned())
                .or_default()
                .push(MessageRead {
                    ticket: ticket.clone(),
                    run_id: run_id.clone(),
                    role: event.text("role").unwrap_or_default().to_owned(),
                    at: event.time,
                });
        }
    }

    /// Every event, in the order the log stored them.
    #[must_use]
    pub fn events(&self) -> &[LoggedEvent] {
        &self.events
    }

    #[must_use]
    pub fn position(&self, id: &str) -> Option<usize> {
        self.positions.get(id).copied()
    }

    pub fn runs(&self) -> impl Iterator<Item = &Run> {
        self.runs.values()
    }

    #[must_use]
    pub fn run(&self, id: &str) -> Option<&Run> {
        self.runs.get(id)
    }

    pub fn tickets(&self) -> impl Iterator<Item = (&TicketId, &TicketHistory)> {
        self.tickets.iter()
    }

    #[must_use]
    pub fn ticket(&self, id: &TicketId) -> Option<&TicketHistory> {
        self.tickets.get(id)
    }

    /// The events about `ticket`, in the order the log stored them.
    pub fn ticket_events(&self, ticket: &TicketId) -> impl Iterator<Item = &LoggedEvent> + Clone {
        self.positions_of(self.ticket_events.get(ticket))
    }

    /// The `message.posted` events, oldest first.
    pub fn messages(&self) -> impl DoubleEndedIterator<Item = &LoggedEvent> {
        self.messages.iter().map(|&p| &self.events[p])
    }

    /// Who the broker handed the message to, oldest first.
    #[must_use]
    pub fn reads(&self, message_id: &str) -> &[MessageRead] {
        self.reads.get(message_id).map_or(&[], Vec::as_slice)
    }

    #[must_use]
    pub fn milestone_closed_at(&self, repo: &RepoRef, milestone: &str) -> Option<jiff::Timestamp> {
        self.milestones_closed
            .get(&(repo.clone(), milestone.to_owned()))
            .copied()
    }

    /// What the log says of each release, by repository and version.
    pub fn releases(&self) -> impl Iterator<Item = (&(RepoRef, String), &ReleaseHistory)> {
        self.releases.iter()
    }

    #[must_use]
    pub fn release(&self, repo: &RepoRef, version: &str) -> Option<&ReleaseHistory> {
        self.releases.get(&(repo.clone(), version.to_owned()))
    }

    /// The events about the release `version` of `repo`, in the order the log stored them.
    pub fn release_events(
        &self,
        repo: &RepoRef,
        version: &str,
    ) -> impl Iterator<Item = &LoggedEvent> + Clone {
        self.positions_of(self.release_events.get(&(repo.clone(), version.to_owned())))
    }

    fn positions_of<'s>(
        &'s self,
        positions: Option<&'s Vec<usize>>,
    ) -> impl Iterator<Item = &'s LoggedEvent> + Clone {
        positions.into_iter().flatten().map(|&p| &self.events[p])
    }

    #[must_use]
    pub fn indexed_at(&self) -> Option<jiff::Timestamp> {
        self.indexed_at
    }
}

#[cfg(test)]
mod tests;
