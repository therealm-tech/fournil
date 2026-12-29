//! The event log, indexed in memory: every event once, and per run, ticket and message what
//! the API answers from. Built at start-up, then fed the events the log gains.

mod event;

use std::collections::{BTreeMap, HashMap};

use domain::repo::RepoRef;
use domain::ticket::TicketId;
use serde_json::Value;

pub use event::LoggedEvent;

const TICKET_OBSERVED: &str = "tech.therealm.fournil.ticket.observed";
const TICKET_MOVED: &str = "tech.therealm.fournil.ticket.moved";
const TICKET_ESCALATED: &str = "tech.therealm.fournil.ticket.escalated";
const TICKET_STUCK: &str = "tech.therealm.fournil.ticket.stuck";
const TICKET_BUDGET_EXCEEDED: &str = "tech.therealm.fournil.ticket_budget.exceeded";
const RUN_STARTED: &str = "tech.therealm.fournil.run.started";
const RUN_ENDED: &str = "tech.therealm.fournil.run.ended";
const QUESTIONS_POSTED: &str = "tech.therealm.fournil.questions.posted";
const BRANCH_PUSHED: &str = "tech.therealm.fournil.branch.pushed";
const PULL_REQUEST_OPENED: &str = "tech.therealm.fournil.pull_request.opened";
pub const MESSAGE_POSTED: &str = "tech.therealm.fournil.message.posted";
const MESSAGE_READ: &str = "tech.therealm.fournil.message.read";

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
    /// The workspace the run was charged to; `None` for a run whose events name none.
    pub workspace: Option<uuid::Uuid>,
    pub started_at: jiff::Timestamp,
    pub ended: Option<RunEnded>,
    /// The profile it counts against, `None` for the workspace defaults.
    pub profile: Option<String>,
    /// The budget whose day it counts in, `None` when it runs without one.
    pub budget: Option<uuid::Uuid>,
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
    /// them: after commits, a failure, a crash or tools it could not get, not after questions or a stop of fournil.
    #[must_use]
    pub fn ends_an_attempt(&self) -> bool {
        self.ended.as_ref().is_some_and(|e| {
            matches!(e.end.as_str(), "crashed" | "tools_unavailable")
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
    /// Set from the alert that it is blocked for too long until it leaves `blocked`.
    pub stuck: Option<Stuck>,
    pub branch: Option<String>,
    pub pull_request: Option<u64>,
    pub needed_a_person: bool,
    /// Its runs, in the order they started.
    pub runs: Vec<String>,
    /// The issue's title as its latest `run.started` gave it.
    pub title: Option<String>,
    pub last_event_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stuck {
    pub blocked_since: Option<jiff::Timestamp>,
    pub reported_at: jiff::Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StateChange {
    /// `None` when the scheduler let the ticket go.
    pub to: Option<String>,
    pub trigger: Option<String>,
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
            TICKET_STUCK => {
                self.stuck = Some(Stuck {
                    blocked_since: event.timestamp("blockedSince"),
                    reported_at: event.time,
                });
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
            RUN_ENDED => {
                if let Some(run) = &event.run_id
                    && !self.runs.contains(run)
                {
                    self.runs.push(run.clone());
                }
            }
            _ => {}
        }
        let state = self.state.as_ref().map(|s| s.to.as_deref());
        if state.is_some_and(|s| s != Some("blocked")) {
            self.stuck = None;
        }
        if state
            .flatten()
            .is_some_and(|s| STATES_NEEDING_A_PERSON.contains(&s))
        {
            self.needed_a_person = true;
        }
    }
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
            profile: None,
            budget: None,
        });
        run.role = text("role").unwrap_or_default();
        run.model = text("model");
        run.base = text("base");
        run.resumed_session = text("resumedSession");
        run.workspace = event.workspace.or(run.workspace);
        run.profile = text("profile");
        run.budget = event.text("budgetId").and_then(|id| id.parse().ok());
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
            profile: None,
            budget: None,
        });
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
