//! `fournil messages`: what the agents shared through the broker, and who read it, from the
//! event log alone.

use std::fmt::Write as _;

use domain::event::{Event, EventKind, MessagePosted, MessageRead, Payload};
use domain::ports::event_log::Position;
use store_postgres::accounts::StoreResult;
use store_postgres::event_log::{PgEventLog, StoredEvent};

use crate::events::printable;

const POSTED: &str = "tech.therealm.fournil.message.posted";
const READ: &str = "tech.therealm.fournil.message.read";

#[derive(Debug, Clone, Copy, Default, clap::ValueEnum)]
pub enum Format {
    /// One block per message, its text escaped, then who read it
    #[default]
    Text,
    /// The matching `message.posted` events and the `message.read` events that delivered
    /// them, as CloudEvents, one per line
    Json,
}

#[derive(Debug, Default, clap::Args)]
pub struct Args {
    /// Only the messages of this project, by its id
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
    #[arg(long, env = "FOURNIL_MESSAGES_FORMAT", value_enum, default_value_t = Format::Text)]
    format: Format,
}

impl Args {
    fn selects(&self, message: &MessagePosted) -> bool {
        let is =
            |wanted: &Option<String>, value: &str| wanted.as_deref().is_none_or(|w| w == value);
        self.project
            .as_ref()
            .is_none_or(|project| message.projects.contains(project))
            && is(&self.forge, &message.ticket.forge)
            && is(&self.repository, &message.ticket.repository)
            && is(&self.run, &message.run_id)
            && self.issue.is_none_or(|issue| issue == message.ticket.issue)
    }
}

/// Reads `log` and renders the messages `args` selects.
///
/// # Errors
///
/// The event log cannot be read.
pub async fn run(log: &PgEventLog, args: &Args) -> StoreResult<String> {
    let stored = log.of_types(Position::default(), &[POSTED, READ]).await?;
    let events: Vec<Event> = stored.iter().filter_map(StoredEvent::event).collect();
    Ok(render(&events, args))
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
        .filter(|e| read(e).is_some_and(|r| r.message_ids.contains(&message.id)))
}

fn render(events: &[Event], args: &Args) -> String {
    let messages: Vec<&Event> = events
        .iter()
        .filter(|e| posted(e).is_some_and(|message| args.selects(message)))
        .collect();
    let mut out = String::new();
    match args.format {
        Format::Json => {
            let mut lines: Vec<&Event> = messages
                .iter()
                .flat_map(|m| std::iter::once(*m).chain(readings(events, m)))
                .collect();
            lines.sort_by_key(|e| e.id);
            lines.dedup_by_key(|e| e.id);
            for event in lines {
                if let Ok(line) = serde_json::to_string(event) {
                    out.push_str(&printable(&line));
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
                    "{} {} {} from {} run {}",
                    message.time,
                    message.id,
                    posted.projects.join(","),
                    posted.ticket.id(),
                    posted.run_id,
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
    use domain::ports::event_log::EventLog as _;

    use super::*;

    fn ticket(repository: &str, issue: u64) -> Ticket {
        Ticket {
            forge: "github.com".into(),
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
                projects: vec!["shop".into()],
                run_id: "r1".into(),
                role: "author".into(),
                text: text.into(),
            },
        )
    }

    fn read_by(id: &str, message: &Event) -> Event {
        stored(
            id,
            MessageRead {
                ticket: ticket("acme/billing", 7),
                projects: vec!["shop".into()],
                run_id: "r2".into(),
                role: "author".into(),
                message_ids: vec![message.id],
            },
        )
    }

    const FIRST: &str = "0193c1f0-0000-7000-8000-000000000001";
    const SECOND: &str = "0193c1f0-0000-7000-8000-000000000002";
    const THIRD: &str = "0193c1f0-0000-7000-8000-000000000003";

    fn of_shop(format: Format) -> Args {
        Args {
            repository: Some("acme/shop".into()),
            format,
            ..Args::default()
        }
    }

    #[test]
    fn shows_each_message_with_its_sender_and_who_read_it() {
        let message = posted_by(FIRST, "acme/shop", "currency is required");
        let events = [message.clone(), read_by(SECOND, &message)];

        let text = render(&events, &Args::default());

        assert_eq!(
            text,
            format!(
                "2026-12-13T10:00:00Z {FIRST} shop from github.com:acme/shop#1 run r1\n  \
                 \"currency is required\"\n  read 2026-12-13T10:00:00Z by github.com:acme/billing#7 run r2\n"
            )
        );
    }

    #[test]
    fn escapes_a_text_that_would_drive_the_terminal() {
        let events = [posted_by(FIRST, "acme/shop", "\u{1b}[2Jgone\nnext")];

        let text = render(&events, &Args::default());

        assert!(text.contains(r#""\u{1b}[2Jgone\nnext""#), "{text}");
    }

    #[test]
    fn keeps_only_the_messages_the_filter_selects() {
        let events = [
            posted_by(FIRST, "acme/shop", "kept"),
            posted_by(SECOND, "acme/billing", "left out"),
        ];

        let text = render(&events, &of_shop(Format::Text));

        assert!(
            text.contains("kept") && !text.contains("left out"),
            "{text}"
        );
    }

    #[test]
    fn keeps_a_message_every_filter_selects_only() {
        let events = [posted_by(FIRST, "acme/shop", "currency is required")];
        let some = |value: &str| Some(value.to_owned());
        let matching = Args {
            project: some("shop"),
            forge: some("github.com"),
            repository: some("acme/shop"),
            issue: Some(1),
            run: some("r1"),
            format: Format::Text,
        };
        let cases = [
            (
                Args {
                    project: some("blog"),
                    ..Args::default()
                },
                false,
            ),
            (
                Args {
                    forge: some("gitlab"),
                    ..Args::default()
                },
                false,
            ),
            (
                Args {
                    issue: Some(2),
                    ..Args::default()
                },
                false,
            ),
            (
                Args {
                    run: some("r2"),
                    ..Args::default()
                },
                false,
            ),
            (matching, true),
        ];

        for (args, expected) in cases {
            let text = render(&events, &args);

            assert_eq!(!text.is_empty(), expected, "{args:?}");
        }
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn reads_the_messages_of_the_log(pool: sqlx::PgPool) {
        let log = PgEventLog::new(pool);
        let kind = match posted_by(FIRST, "acme/shop", "currency is required").payload {
            Payload::Known(kind) => kind,
            unknown @ Payload::Unknown { .. } => panic!("{unknown:?}"),
        };
        let event = NewEvent::new(
            Source::Broker,
            jiff::Timestamp::now(),
            &Cause::start(),
            kind,
        );
        log.append(&event).await.unwrap();
        log.append(&crate::testing::escalated(1)).await.unwrap();

        let text = run(&log, &Args::default()).await.unwrap();

        assert!(text.contains("currency is required"), "{text}");
    }

    #[test]
    fn writes_the_messages_and_their_readings_as_cloudevents_lines() {
        let message = posted_by(FIRST, "acme/shop", "currency is required");
        let other = posted_by(THIRD, "acme/billing", "left out");
        let events = [message.clone(), read_by(SECOND, &message), other];

        let json = render(&events, &of_shop(Format::Json));

        let types: Vec<String> = json
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["type"].to_string())
            .collect();
        assert_eq!(types, [format!("\"{POSTED}\""), format!("\"{READ}\"")]);
    }
}
