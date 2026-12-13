//! Event log appended to a JSONL file: one event per line, each naming its ticket and its run.

use std::io;
use std::path::{Path, PathBuf};

use domain::event::Event;
use domain::ports::event_log::EventLog;
use domain::ports::{PortError, PortResult};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::sync::Mutex;

/// The event log of one fournil instance, written only by appending.
#[derive(Debug)]
pub struct JsonlEventLog {
    path: PathBuf,
    file: Mutex<File>,
}

impl JsonlEventLog {
    /// The log's file name in fournil's state directory.
    pub const FILE_NAME: &str = "events.jsonl";

    /// Opens the log in `state_dir`, creating both when missing.
    ///
    /// # Errors
    ///
    /// The directory cannot be created, or the file cannot be opened for appending.
    pub async fn in_state_dir(state_dir: &Path) -> io::Result<Self> {
        tokio::fs::create_dir_all(state_dir).await?;
        Self::open(state_dir.join(Self::FILE_NAME)).await
    }

    /// Opens the log at `path`, creating it when missing. A last line left unfinished by a
    /// crash is ended first, so it never runs into the next event.
    ///
    /// # Errors
    ///
    /// The file cannot be opened, read or written.
    pub async fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&path)
            .await?;
        if ends_unfinished(&mut file).await? {
            tracing::warn!(path = %path.display(), "ending a last line left unfinished");
            file.write_all(b"\n").await?;
            file.flush().await?;
        }
        tracing::debug!(path = %path.display(), "event log open");
        Ok(Self {
            path,
            file: Mutex::new(file),
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

async fn ends_unfinished(file: &mut File) -> io::Result<bool> {
    let len = file.metadata().await?.len();
    if len == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(len - 1)).await?;
    let mut last = [0; 1];
    file.read_exact(&mut last).await?;
    Ok(last != *b"\n")
}

impl EventLog for JsonlEventLog {
    async fn append(&self, event: &Event) -> PortResult<()> {
        let mut line = serde_json::to_vec(event).map_err(|e| PortError::Other(e.into()))?;
        line.push(b'\n');
        let mut file = self.file.lock().await;
        let written = async {
            file.write_all(&line).await?;
            file.flush().await
        }
        .await;
        written.map_err(|error| {
            tracing::warn!(path = %self.path.display(), %error, "cannot append to the event log");
            PortError::Transient(error.into())
        })?;
        tracing::trace!(ticket = ?event.ticket, run = ?event.run, "event appended");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use domain::event::{BudgetScope, EventKind};
    use domain::repo::RepoRef;
    use domain::run::{RunId, Usd};
    use domain::ticket::{IssueNumber, TicketId};

    use super::*;

    fn event(ticket: Option<u64>, run: Option<&str>, kind: EventKind) -> Event {
        Event {
            at: "2026-12-13T10:00:00Z".parse().unwrap(),
            ticket: ticket.map(|issue| TicketId {
                repo: RepoRef::new("github", "acme/shop"),
                issue: IssueNumber(issue),
            }),
            run: run.map(|r| RunId(r.into())),
            kind,
        }
    }

    fn needs_human(issue: u64, run: &str) -> Event {
        event(
            Some(issue),
            Some(run),
            EventKind::NeedsHuman {
                reason: "attempts spent".into(),
            },
        )
    }

    fn lines(path: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    async fn log_with(dir: &Path, events: &[Event]) -> JsonlEventLog {
        let log = JsonlEventLog::in_state_dir(dir).await.unwrap();
        for e in events {
            log.append(e).await.unwrap();
        }
        log
    }

    #[tokio::test]
    async fn writes_one_event_per_line_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let events = [needs_human(1, "run-a"), needs_human(2, "run-b")];

        let log = log_with(dir.path(), &events).await;

        let written: Vec<Event> = lines(log.path())
            .into_iter()
            .map(|v| serde_json::from_value(v).unwrap())
            .collect();
        assert_eq!(written, events);
    }

    #[tokio::test]
    async fn creates_the_state_directory_and_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("var/lib/fournil");

        let log = JsonlEventLog::in_state_dir(&state_dir).await.unwrap();

        assert_eq!(log.path(), state_dir.join("events.jsonl"));
        assert!(log.path().is_file());
    }

    #[tokio::test]
    async fn keeps_what_an_earlier_instance_wrote() {
        let dir = tempfile::tempdir().unwrap();
        drop(log_with(dir.path(), &[needs_human(1, "run-a")]).await);
        let log = JsonlEventLog::in_state_dir(dir.path()).await.unwrap();

        log.append(&needs_human(2, "run-b")).await.unwrap();

        assert_eq!(lines(log.path()).len(), 2);
    }

    #[tokio::test]
    async fn ends_a_line_a_crash_left_unfinished_before_appending() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(JsonlEventLog::FILE_NAME);
        std::fs::write(&path, "{\"at\":\"2026-12-13T09:59:59Z\",\"tick").unwrap();
        let log = JsonlEventLog::open(&path).await.unwrap();

        log.append(&needs_human(1, "run-a")).await.unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content.lines().count(), 2);
        assert_eq!(
            serde_json::from_str::<Event>(content.lines().last().unwrap()).unwrap(),
            needs_human(1, "run-a")
        );
    }

    #[tokio::test]
    async fn writes_a_null_ticket_and_run_on_an_event_about_neither() {
        let dir = tempfile::tempdir().unwrap();
        let daily = event(
            None,
            None,
            EventKind::BudgetExceeded {
                scope: BudgetScope::Daily,
                spent: Usd(50.0),
                limit: Usd(50.0),
            },
        );

        let log = log_with(dir.path(), &[daily]).await;

        let line = &lines(log.path())[0];
        assert_eq!(line["ticket"], serde_json::Value::Null);
        assert_eq!(line["run"], serde_json::Value::Null);
    }

    #[tokio::test]
    async fn tells_the_story_of_one_ticket_as_a_filter_on_its_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = log_with(
            dir.path(),
            &[
                needs_human(1, "run-a"),
                needs_human(2, "run-b"),
                needs_human(1, "run-c"),
            ],
        )
        .await;

        let story: Vec<_> = lines(log.path())
            .into_iter()
            .filter(|l| l["ticket"]["repo"]["path"] == "acme/shop" && l["ticket"]["issue"] == 1)
            .map(|l| l["run"].clone())
            .collect();

        assert_eq!(story, ["run-a", "run-c"]);
    }

    #[tokio::test]
    async fn refuses_a_path_it_cannot_append_to() {
        let dir = tempfile::tempdir().unwrap();

        let log = JsonlEventLog::open(dir.path()).await;

        assert!(log.is_err());
    }
}
