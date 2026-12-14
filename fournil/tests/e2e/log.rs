//! What a `fournil run` recorded in its state directory: the event log and the manifests of its
//! runs. The waits and the checks of every scenario read them through here.

use std::path::Path;

use domain::event::{
    Event, EventId, EventKind, MessagePosted, MessageRead, MilestoneStuck, Payload,
    PullRequestOpened, QuestionsPosted, ReleaseNoteSource, ReleasePublished, ReplyReceived,
    RunEnded, RunStarted, Ticket, TicketEscalated, TicketMoved, VerdictPosted,
};
use domain::run::{Manifest, RunEnd};

pub struct Log {
    events: Vec<Event>,
    runs: Vec<Manifest>,
}

/// An event's data, with when it happened and its id.
#[derive(Debug)]
pub struct At<'a, T> {
    pub time: jiff::Timestamp,
    pub id: EventId,
    pub data: &'a T,
}

impl Log {
    /// What fournil has written so far. A line or a manifest it is still writing is left out.
    pub fn read(state_dir: &Path) -> Self {
        let events = std::fs::read_to_string(state_dir.join("events.jsonl")).unwrap_or_default();
        let runs = std::fs::read_dir(state_dir.join("artifacts/runs"))
            .into_iter()
            .flatten()
            .filter_map(|run| std::fs::read_to_string(run.ok()?.path().join("manifest.json")).ok())
            .filter_map(|text| serde_json::from_str(&text).ok())
            .collect();
        Self {
            runs,
            ..Self::parse(&events)
        }
    }

    /// The events of an `events.jsonl`, with no run manifest.
    pub fn parse(events: &str) -> Self {
        Self {
            events: events
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect(),
            runs: Vec::new(),
        }
    }

    fn select<'a, T>(&'a self, pick: impl Fn(&'a EventKind) -> Option<&'a T>) -> Vec<At<'a, T>> {
        self.events
            .iter()
            .filter_map(|e| match &e.payload {
                Payload::Known(kind) => Some(At {
                    time: e.time,
                    id: e.id,
                    data: pick(kind)?,
                }),
                Payload::Unknown { .. } => None,
            })
            .collect()
    }

    pub fn moves(&self, ticket: &Ticket) -> Vec<At<'_, TicketMoved>> {
        self.select(|k| match k {
            EventKind::TicketMoved(m) if m.ticket == *ticket => Some(m),
            _ => None,
        })
    }

    pub fn moved(&self, ticket: &Ticket, from: &str, to: &str) -> bool {
        self.moves(ticket)
            .iter()
            .any(|m| m.data.from == from && m.data.to.as_deref() == Some(to))
    }

    pub fn questions(&self, ticket: &Ticket) -> Vec<At<'_, QuestionsPosted>> {
        self.select(|k| match k {
            EventKind::QuestionsPosted(q) if q.ticket == *ticket => Some(q),
            _ => None,
        })
    }

    pub fn replies(&self, ticket: &Ticket) -> Vec<At<'_, ReplyReceived>> {
        self.select(|k| match k {
            EventKind::ReplyReceived(r) if r.ticket == *ticket => Some(r),
            _ => None,
        })
    }

    pub fn escalations(&self, ticket: &Ticket) -> Vec<At<'_, TicketEscalated>> {
        self.select(|k| match k {
            EventKind::TicketEscalated(e) if e.ticket == *ticket => Some(e),
            _ => None,
        })
    }

    pub fn verdicts(&self, ticket: &Ticket) -> Vec<At<'_, VerdictPosted>> {
        self.select(|k| match k {
            EventKind::VerdictPosted(v) if v.ticket == *ticket => Some(v),
            _ => None,
        })
    }

    /// The ticket's last pull request.
    pub fn pull_request(&self, ticket: &Ticket) -> Option<&PullRequestOpened> {
        self.select(|k| match k {
            EventKind::PullRequestOpened(p) if p.ticket == *ticket => Some(p),
            _ => None,
        })
        .last()
        .map(|p| p.data)
    }

    pub fn runs_started(&self, ticket: &Ticket) -> Vec<At<'_, RunStarted>> {
        self.select(|k| match k {
            EventKind::RunStarted(r) if r.ticket == *ticket => Some(r),
            _ => None,
        })
    }

    pub fn runs_ended(&self) -> Vec<At<'_, RunEnded>> {
        self.select(|k| match k {
            EventKind::RunEnded(r) => Some(r),
            _ => None,
        })
    }

    /// The ids of every run fournil started: those of its manifests and of its `run.started`.
    pub fn run_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.runs.iter().map(|m| m.run.0.as_str()).collect();
        for started in self.select(|k| match k {
            EventKind::RunStarted(r) => Some(r),
            _ => None,
        }) {
            if !ids.contains(&started.data.run_id.as_str()) {
                ids.push(&started.data.run_id);
            }
        }
        ids
    }

    pub fn messages_posted(&self, ticket: &Ticket) -> Vec<At<'_, MessagePosted>> {
        self.select(|k| match k {
            EventKind::MessagePosted(m) if m.ticket == *ticket => Some(m),
            _ => None,
        })
    }

    pub fn messages_read(&self, ticket: &Ticket) -> Vec<At<'_, MessageRead>> {
        self.select(|k| match k {
            EventKind::MessageRead(m) if m.ticket == *ticket => Some(m),
            _ => None,
        })
    }

    pub fn releases_published(&self) -> Vec<At<'_, ReleasePublished>> {
        self.select(|k| match k {
            EventKind::ReleasePublished(r) => Some(r),
            _ => None,
        })
    }

    /// How the note of the release pull request of `version` on `forge` was written, when
    /// fournil recorded it.
    pub fn release_note(&self, forge: &str, version: &str) -> Option<&ReleaseNoteSource> {
        self.select(|k| match k {
            EventKind::ReleasePullRequestOpened(r)
                if r.repository.forge == forge && r.version == version =>
            {
                r.note.as_ref()
            }
            _ => None,
        })
        .last()
        .map(|r| r.data)
    }

    pub fn stuck(&self) -> Vec<At<'_, MilestoneStuck>> {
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
