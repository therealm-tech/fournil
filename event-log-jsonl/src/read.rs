use std::io::{self, BufRead, BufReader};
use std::path::Path;

use domain::event::Event;
use serde_json::Value;

/// Reads every event of the log at `path`, in the order they were appended. A line that does
/// not read, such as one a crash left unfinished, is skipped with a warning.
///
/// # Errors
///
/// The file cannot be opened or read.
pub fn read_events(path: &Path) -> io::Result<Vec<Event>> {
    let file = std::fs::File::open(path)?;
    let mut events = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(&line) {
            Ok(event) => events.push(event),
            Err(error) => {
                tracing::warn!(path = %path.display(), line = index + 1, %error, "skipping an event that does not read");
            }
        }
    }
    tracing::debug!(path = %path.display(), events = events.len(), "event log read");
    Ok(events)
}

/// Which events to keep: every criterion set must hold, and an unset one keeps everything.
/// The fields are those of the events' data, so it applies to every type that carries them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventFilter {
    /// CloudEvents types; empty keeps every type.
    pub types: Vec<String>,
    pub project: Option<String>,
    pub forge: Option<String>,
    pub repository: Option<String>,
    pub issue: Option<u64>,
    pub run: Option<String>,
    pub milestone: Option<String>,
}

impl EventFilter {
    #[must_use]
    pub fn matches(&self, event: &Event) -> bool {
        if !self.types.is_empty() && !self.types.iter().any(|t| t == event.type_name()) {
            return false;
        }
        let Ok(data) = event.data() else {
            return false;
        };
        let text = |field: &str, wanted: Option<&String>| {
            wanted.is_none_or(|wanted| data.get(field).and_then(Value::as_str) == Some(wanted))
        };
        text("project", self.project.as_ref())
            && text("forge", self.forge.as_ref())
            && text("repository", self.repository.as_ref())
            && text("runId", self.run.as_ref())
            && text("milestone", self.milestone.as_ref())
            && self
                .issue
                .is_none_or(|issue| data.get("issue").and_then(Value::as_u64) == Some(issue))
    }
}

#[cfg(test)]
mod tests {
    use domain::event::{
        Cause, EventId, EventKind, MessagePosted, NewEvent, Source, Ticket, TicketEscalated,
    };

    use super::*;

    fn stored(kind: impl Into<EventKind>) -> Event {
        NewEvent::new(
            Source::Broker,
            "2026-12-13T10:00:00Z".parse().unwrap(),
            &Cause::start(),
            kind,
        )
        .stored(EventId::generate())
    }

    fn ticket(repository: &str, issue: u64) -> Ticket {
        Ticket {
            forge: "github".into(),
            repository: repository.into(),
            issue,
        }
    }

    fn posted(repository: &str, issue: u64, run: &str) -> Event {
        stored(MessagePosted {
            ticket: ticket(repository, issue),
            workspace_id: None,
            project: "shop".into(),
            run_id: run.into(),
            role: "author".into(),
            milestone: Some("1.2.0".into()),
            text: "currency becomes required".into(),
        })
    }

    fn escalated(repository: &str, issue: u64) -> Event {
        stored(TicketEscalated {
            ticket: ticket(repository, issue),
            run_id: None,
            reason: "attempts spent".into(),
        })
    }

    fn write(dir: &Path, lines: &[String]) -> std::path::PathBuf {
        let path = dir.join("events.jsonl");
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        path
    }

    #[test]
    fn reads_the_events_in_the_order_they_were_appended() {
        let dir = tempfile::tempdir().unwrap();
        let events = [posted("acme/shop", 1, "r1"), escalated("acme/shop", 2)];
        let path = write(
            dir.path(),
            &events.each_ref().map(|e| serde_json::to_string(e).unwrap()),
        );

        let read = read_events(&path).unwrap();

        assert_eq!(read, events);
    }

    #[test]
    fn skips_a_line_that_does_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let event = escalated("acme/shop", 2);
        let path = write(
            dir.path(),
            &[
                "{\"specversion\":\"1.0\",\"id".to_owned(),
                serde_json::to_string(&event).unwrap(),
            ],
        );

        let read = read_events(&path).unwrap();

        assert_eq!(read, [event]);
    }

    #[test]
    fn refuses_a_log_that_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();

        let read = read_events(&dir.path().join("events.jsonl"));

        assert!(read.is_err());
    }

    #[test]
    fn keeps_everything_when_nothing_is_set() {
        let filter = EventFilter::default();

        let kept = filter.matches(&escalated("acme/shop", 2));

        assert!(kept);
    }

    #[test]
    fn keeps_only_the_types_it_names() {
        let filter = EventFilter {
            types: vec!["tech.therealm.fournil.message.posted".into()],
            ..EventFilter::default()
        };
        let events = [posted("acme/shop", 1, "r1"), escalated("acme/shop", 1)];

        let kept = events.map(|e| filter.matches(&e));

        assert_eq!(kept, [true, false]);
    }

    #[test]
    fn keeps_the_events_of_one_ticket() {
        let filter = EventFilter {
            forge: Some("github".into()),
            repository: Some("acme/shop".into()),
            issue: Some(1),
            ..EventFilter::default()
        };
        let events = [
            posted("acme/shop", 1, "r1"),
            posted("acme/shop", 2, "r2"),
            posted("acme/billing", 1, "r3"),
        ];

        let kept = events.map(|e| filter.matches(&e));

        assert_eq!(kept, [true, false, false]);
    }

    #[test]
    fn keeps_the_events_of_one_project_run_and_milestone() {
        let filter = EventFilter {
            project: Some("shop".into()),
            run: Some("r1".into()),
            milestone: Some("1.2.0".into()),
            ..EventFilter::default()
        };
        let events = [posted("acme/shop", 1, "r1"), posted("acme/shop", 1, "r2")];

        let kept = events.map(|e| filter.matches(&e));

        assert_eq!(kept, [true, false]);
    }

    #[test]
    fn leaves_out_an_event_without_the_field_it_filters_on() {
        let filter = EventFilter {
            run: Some("r1".into()),
            ..EventFilter::default()
        };

        let kept = filter.matches(&escalated("acme/shop", 1));

        assert!(!kept);
    }
}
