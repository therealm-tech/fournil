//! What a `fournil standalone` recorded in its state directory: the event log and the manifests of its
//! runs. The waits and the checks of every scenario read them through here.

use std::path::Path;

use domain::event::{
    Event, EventKind, MilestoneStuck, Payload, QuestionsPosted, ReplyReceived, Ticket,
    TicketEscalated, TicketMoved, VerdictPosted,
};
use domain::run::{Manifest, RunEnd};

pub struct Log {
    events: Vec<Event>,
    runs: Vec<Manifest>,
}

impl Log {
    /// What fournil has written so far. A line or a manifest it is still writing is left out.
    pub fn read(state_dir: &Path) -> Self {
        let events = std::fs::read_to_string(state_dir.join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let runs = std::fs::read_dir(state_dir.join("artifacts/runs"))
            .into_iter()
            .flatten()
            .filter_map(|run| std::fs::read_to_string(run.ok()?.path().join("manifest.json")).ok())
            .filter_map(|text| serde_json::from_str(&text).ok())
            .collect();
        Self { events, runs }
    }

    fn select<'a, T>(&'a self, pick: impl Fn(&'a EventKind) -> Option<&'a T>) -> Vec<&'a T> {
        self.events
            .iter()
            .filter_map(|e| match &e.payload {
                Payload::Known(kind) => pick(kind),
                Payload::Unknown { .. } => None,
            })
            .collect()
    }

    pub fn moves(&self, ticket: &Ticket) -> Vec<&TicketMoved> {
        self.select(|k| match k {
            EventKind::TicketMoved(m) if m.ticket == *ticket => Some(m),
            _ => None,
        })
    }

    pub fn moved(&self, ticket: &Ticket, from: &str, to: &str) -> bool {
        self.moves(ticket)
            .iter()
            .any(|m| m.from == from && m.to.as_deref() == Some(to))
    }

    pub fn questions(&self, ticket: &Ticket) -> Vec<&QuestionsPosted> {
        self.select(|k| match k {
            EventKind::QuestionsPosted(q) if q.ticket == *ticket => Some(q),
            _ => None,
        })
    }

    pub fn replies(&self, ticket: &Ticket) -> Vec<&ReplyReceived> {
        self.select(|k| match k {
            EventKind::ReplyReceived(r) if r.ticket == *ticket => Some(r),
            _ => None,
        })
    }

    pub fn escalations(&self, ticket: &Ticket) -> Vec<&TicketEscalated> {
        self.select(|k| match k {
            EventKind::TicketEscalated(e) if e.ticket == *ticket => Some(e),
            _ => None,
        })
    }

    pub fn verdicts(&self, ticket: &Ticket) -> Vec<&VerdictPosted> {
        self.select(|k| match k {
            EventKind::VerdictPosted(v) if v.ticket == *ticket => Some(v),
            _ => None,
        })
    }

    pub fn stuck(&self) -> Vec<&MilestoneStuck> {
        self.select(|k| match k {
            EventKind::MilestoneStuck(s) => Some(s),
            _ => None,
        })
    }

    /// Why the runs that crashed did, from their manifests.
    pub fn crashes(&self) -> Vec<&str> {
        self.runs
            .iter()
            .filter_map(|run| match &run.end {
                Some(RunEnd::Crashed { reason }) => Some(reason.as_str()),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use domain::event::{Cause, EventId, NewEvent, Source};

    use super::*;

    fn ticket(forge: &str, issue: u64) -> Ticket {
        Ticket {
            forge: forge.to_owned(),
            repository: "group/sandbox".to_owned(),
            issue,
        }
    }

    fn moved(ticket: Ticket, from: &str, to: &str) -> String {
        let moved = TicketMoved {
            ticket,
            run_id: None,
            version: 1,
            from: from.to_owned(),
            trigger: "marked_ready".to_owned(),
            to: Some(to.to_owned()),
        };
        let event = NewEvent::new(
            Source::Scheduler,
            jiff::Timestamp::now(),
            &Cause::start(),
            moved,
        );
        serde_json::to_string(&event.stored(EventId::generate())).unwrap()
    }

    #[test]
    fn tells_apart_the_tickets_of_two_forges_with_the_same_number() {
        let dir = tempfile::tempdir().unwrap();
        let lines = [
            moved(ticket("github", 7), "ready", "spec-check"),
            moved(ticket("gitlab", 7), "spec-check", "blocked"),
        ];
        std::fs::write(dir.path().join("events.jsonl"), lines.join("\n")).unwrap();

        let log = Log::read(dir.path());

        assert!(log.moved(&ticket("gitlab", 7), "spec-check", "blocked"));
        assert!(!log.moved(&ticket("github", 7), "spec-check", "blocked"));
    }
}
