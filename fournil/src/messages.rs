//! `fournil messages`: what the agents shared through the broker, and who read it, from the
//! event log alone.

use std::fmt::Write as _;
use std::path::PathBuf;

use domain::event::{Event, EventKind, MessagePosted, MessageRead, Payload};
use event_log_jsonl::{EventFilter, JsonlEventLog, read_events};

const POSTED: &str = "tech.therealm.fournil.message.posted";
const READ: &str = "tech.therealm.fournil.message.read";

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum Format {
    /// One block per message, its text escaped, then who read it
    Text,
    /// The matching `message.posted` events and the `message.read` events that delivered
    /// them, as CloudEvents, one per line
    Json,
}

#[derive(Debug, clap::Args)]
pub struct Args {
    /// fournil's state directory, which holds the event log
    #[arg(long, env = "FOURNIL_STATE_DIR")]
    state_dir: PathBuf,
    /// Only the messages of this project
    #[arg(long, env = "FOURNIL_MESSAGES_PROJECT")]
    project: Option<String>,
    /// Only the messages posted from this forge
    #[arg(long, env = "FOURNIL_MESSAGES_FORGE")]
    forge: Option<String>,
    /// Only the messages posted from this repository, its path on its forge
    #[arg(long, env = "FOURNIL_MESSAGES_REPOSITORY")]
    repository: Option<String>,
    /// Only the messages posted from this issue
    #[arg(long, env = "FOURNIL_MESSAGES_ISSUE")]
    issue: Option<u64>,
    /// Only the messages posted by this run
    #[arg(long, env = "FOURNIL_MESSAGES_RUN")]
    run: Option<String>,
    /// Only the messages posted from tickets of this milestone
    #[arg(long, env = "FOURNIL_MESSAGES_MILESTONE")]
    milestone: Option<String>,
    #[arg(long, env = "FOURNIL_MESSAGES_FORMAT", value_enum, default_value_t = Format::Text)]
    format: Format,
}

impl Args {
    fn filter(&self) -> EventFilter {
        EventFilter {
            types: vec![POSTED.to_owned()],
            project: self.project.clone(),
            forge: self.forge.clone(),
            repository: self.repository.clone(),
            issue: self.issue,
            run: self.run.clone(),
            milestone: self.milestone.clone(),
        }
    }
}

/// Reads the log and renders the messages `args` selects.
///
/// # Errors
///
/// The event log cannot be read.
pub fn run(args: &Args) -> std::io::Result<String> {
    let events = read_events(&args.state_dir.join(JsonlEventLog::FILE_NAME))?;
    Ok(render(&events, &args.filter(), args.format))
}

fn posted(event: &Event) -> Option<&MessagePosted> {
    match &event.payload {
        Payload::Known(EventKind::MessagePosted(posted)) => Some(posted),
        _ => None,
    }
}

fn read(event: &Event) -> Option<&MessageRead> {
    match &event.payload {
        Payload::Known(EventKind::MessageRead(read)) => Some(read),
        _ => None,
    }
}

/// The `message.read` events that delivered `message`.
fn readings<'a>(events: &'a [Event], message: &'a Event) -> impl Iterator<Item = &'a Event> {
    events
        .iter()
        .filter(|e| e.type_name() == READ)
        .filter(|e| read(e).is_some_and(|r| r.message_ids.contains(&message.id)))
}

fn render(events: &[Event], filter: &EventFilter, format: Format) -> String {
    let messages: Vec<&Event> = events.iter().filter(|e| filter.matches(e)).collect();
    let mut out = String::new();
    match format {
        Format::Json => {
            let mut lines: Vec<&Event> = messages
                .iter()
                .flat_map(|m| std::iter::once(*m).chain(readings(events, m)))
                .collect();
            lines.sort_by_key(|e| e.id);
            lines.dedup_by_key(|e| e.id);
            for event in lines {
                if let Ok(line) = serde_json::to_string(event) {
                    out.push_str(&line);
                    out.push('\n');
                }
            }
        }
        Format::Text => {
            for message in messages {
                let Some(posted) = posted(message) else {
                    continue;
                };
                let _ = writeln!(
                    out,
                    "{} {} {} from {} run {}{}",
                    message.time,
                    message.id,
                    posted.project,
                    posted.ticket.id(),
                    posted.run_id,
                    posted
                        .milestone
                        .as_ref()
                        .map_or_else(String::new, |m| format!(" milestone {m}")),
                );
                // The text is an agent's: escaped, it cannot drive the terminal.
                let _ = writeln!(out, "  {:?}", posted.text);
                for reading in readings(events, message) {
                    if let Some(r) = read(reading) {
                        let _ = writeln!(
                            out,
                            "  read {} by {} run {}",
                            reading.time,
                            r.ticket.id(),
                            r.run_id
                        );
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use domain::event::{Cause, EventId, NewEvent, Source, Ticket};

    use super::*;

    fn ticket(repository: &str, issue: u64) -> Ticket {
        Ticket {
            forge: "github".into(),
            repository: repository.into(),
            issue,
        }
    }

    fn stored(id: &str, kind: impl Into<EventKind>) -> Event {
        NewEvent::new(
            Source::Broker,
            "2026-12-13T10:00:00Z".parse().unwrap(),
            &Cause::start(),
            kind,
        )
        .stored(EventId(id.parse().unwrap()))
    }

    fn posted_by(id: &str, repository: &str, text: &str) -> Event {
        stored(
            id,
            MessagePosted {
                ticket: ticket(repository, 1),
                workspace_id: None,
                project: "shop".into(),
                run_id: "r1".into(),
                role: "author".into(),
                milestone: Some("1.2.0".into()),
                text: text.into(),
            },
        )
    }

    fn read_by(id: &str, message: &Event) -> Event {
        stored(
            id,
            MessageRead {
                ticket: ticket("acme/billing", 7),
                project: "shop".into(),
                run_id: "r2".into(),
                role: "author".into(),
                message_ids: vec![message.id],
            },
        )
    }

    const FIRST: &str = "0193c1f0-0000-7000-8000-000000000001";
    const SECOND: &str = "0193c1f0-0000-7000-8000-000000000002";
    const THIRD: &str = "0193c1f0-0000-7000-8000-000000000003";

    fn filter() -> EventFilter {
        EventFilter {
            types: vec![POSTED.to_owned()],
            ..EventFilter::default()
        }
    }

    #[test]
    fn shows_each_message_with_its_sender_and_who_read_it() {
        let message = posted_by(FIRST, "acme/shop", "currency is required");
        let events = [message.clone(), read_by(SECOND, &message)];

        let text = render(&events, &filter(), Format::Text);

        assert_eq!(
            text,
            format!(
                "2026-12-13T10:00:00Z {FIRST} shop from github:acme/shop#1 run r1 milestone 1.2.0\n  \
                 \"currency is required\"\n  read 2026-12-13T10:00:00Z by github:acme/billing#7 run r2\n"
            )
        );
    }

    #[test]
    fn escapes_a_text_that_would_drive_the_terminal() {
        let events = [posted_by(FIRST, "acme/shop", "\u{1b}[2Jgone\nnext")];

        let text = render(&events, &filter(), Format::Text);

        assert!(text.contains(r#""\u{1b}[2Jgone\nnext""#), "{text}");
    }

    #[test]
    fn keeps_only_the_messages_the_filter_selects() {
        let events = [
            posted_by(FIRST, "acme/shop", "kept"),
            posted_by(SECOND, "acme/billing", "left out"),
        ];
        let filter = EventFilter {
            repository: Some("acme/shop".into()),
            ..filter()
        };

        let text = render(&events, &filter, Format::Text);

        assert!(
            text.contains("kept") && !text.contains("left out"),
            "{text}"
        );
    }

    #[test]
    fn writes_the_messages_and_their_readings_as_cloudevents_lines() {
        let message = posted_by(FIRST, "acme/shop", "currency is required");
        let other = posted_by(THIRD, "acme/billing", "left out");
        let events = [message.clone(), read_by(SECOND, &message), other];
        let filter = EventFilter {
            repository: Some("acme/shop".into()),
            ..filter()
        };

        let json = render(&events, &filter, Format::Json);

        let types: Vec<String> = json
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["type"].to_string())
            .collect();
        assert_eq!(types, [format!("\"{POSTED}\""), format!("\"{READ}\"")]);
    }
}
