//! `fournil events`: exports the event log as JSONL.

use std::error::Error;
use std::fmt::Write as _;
use std::io::{ErrorKind, Write};

use domain::ports::event_log::Position;
use store_postgres::event_log::PgEventLog;

/// Writes every event of `log` to `out` in the order it was appended, one CloudEvents document
/// per line. A reader that closes `out` early, such as `head`, ends the export.
///
/// # Errors
///
/// The database's, or `out`'s.
pub async fn export(log: &PgEventLog, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
    let mut position = Position::default();
    loop {
        let events = log.after(position).await?;
        let Some(last) = events.last() else {
            return Ok(());
        };
        position = last.position;
        let written = events
            .iter()
            .try_for_each(|event| writeln!(out, "{}", printable(&event.document)))
            .and_then(|()| out.flush());
        match written {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::BrokenPipe => return Ok(()),
            Err(error) => return Err(error.into()),
        }
    }
}

/// `json` with the characters that drive a terminal escaped: serializers leave DEL, the C1 controls
/// and the bidirectional overrides as they are, and an agent may have written them.
pub fn printable(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        match c {
            '\u{7f}'..='\u{9f}'
            | '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use domain::config::Component;
    use domain::event::Event;
    use domain::ports::event_log::EventLog as _;
    use sqlx::PgPool;
    use store_postgres::testing::as_component;

    use super::*;
    use crate::testing::escalated;

    #[test]
    fn escapes_what_drives_a_terminal_and_keeps_the_same_json() {
        let text = "caf\u{e9} \u{9b}2J \u{7f} \u{202e}";
        let json = serde_json::to_string(text).unwrap();

        let printed = printable(&json);

        assert_eq!(printed, r#""café \u009b2J \u007f \u202e""#);
        assert_eq!(serde_json::from_str::<String>(&printed).unwrap(), text);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn writes_one_event_per_line_in_the_order_of_the_log(pool: PgPool) {
        let writer = PgEventLog::new(as_component(&pool, Component::Scheduler).await);
        let events = [escalated(1), escalated(2)];
        let mut stored = Vec::new();
        for event in &events {
            stored.push(event.stored(writer.append(event).await.unwrap()));
        }
        let log = PgEventLog::new(as_component(&pool, Component::Ui).await);
        let mut out = Vec::new();

        let exported = export(&log, &mut out).await;

        assert!(exported.is_ok(), "{exported:?}");
        let lines: Vec<Event> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines, stored);
    }
}
