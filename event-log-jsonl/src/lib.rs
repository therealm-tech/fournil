//! Event log appended to a JSONL file: one CloudEvents document per line, and the reader
//! with which fournil's own tools look back through it.

mod read;

use std::io;
use std::path::{Path, PathBuf};

use domain::event::{EventId, NewEvent};
use domain::ports::event_log::EventLog;
use domain::ports::{PortError, PortResult};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::sync::Mutex;

pub use crate::read::{EventFilter, read_events};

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
    async fn append(&self, event: &NewEvent) -> PortResult<EventId> {
        let event = event.stored(EventId::generate());
        let mut line = serde_json::to_vec(&event).map_err(|e| PortError::Other(e.into()))?;
        line.push(b'\n');
        let mut file = self.file.lock().await;
        let written = async {
            file.write_all(&line).await?;
            file.flush().await
        }
        .await;
        written.map_err(|error| {
            tracing::warn!(path = %self.path.display(), event_id = %event.id, event_type = event.type_name(), %error, "cannot append to the event log");
            PortError::Transient(error.into())
        })?;
        tracing::debug!(
            event_id = %event.id,
            event_type = event.type_name(),
            subject = event.subject,
            correlation_id = event.cause.correlation_id,
            "event appended"
        );
        Ok(event.id)
    }
}

#[cfg(test)]
mod tests {
    use domain::event::{
        Cause, DailyBudgetExceeded, Event, EventKind, Payload, Source, Spending, TicketEscalated,
    };
    use domain::repo::RepoRef;
    use domain::run::Usd;
    use domain::ticket::{IssueNumber, TicketId};

    use super::*;

    fn new_event(kind: impl Into<EventKind>) -> NewEvent {
        NewEvent::new(
            Source::Scheduler,
            "2026-12-13T10:00:00Z".parse().unwrap(),
            &Cause::start(),
            kind,
        )
    }

    fn escalated(issue: u64) -> NewEvent {
        let ticket = TicketId {
            repo: RepoRef::new("github", "acme/shop"),
            issue: IssueNumber(issue),
        };
        new_event(TicketEscalated {
            ticket: (&ticket).into(),
            run_id: None,
            reason: "attempts spent".into(),
        })
    }

    fn lines(path: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn kinds(path: &Path) -> Vec<EventKind> {
        lines(path)
            .into_iter()
            .map(
                |v| match serde_json::from_value::<Event>(v).unwrap().payload {
                    Payload::Known(kind) => kind,
                    unknown @ Payload::Unknown { .. } => panic!("{unknown:?}"),
                },
            )
            .collect()
    }

    async fn log_with(dir: &Path, events: &[NewEvent]) -> JsonlEventLog {
        let log = JsonlEventLog::in_state_dir(dir).await.unwrap();
        for e in events {
            log.append(e).await.unwrap();
        }
        log
    }

    #[tokio::test]
    async fn writes_one_event_per_line_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let events = [escalated(1), escalated(2)];

        let log = log_with(dir.path(), &events).await;

        assert_eq!(kinds(log.path()), events.map(|e| e.kind).to_vec(),);
    }

    #[tokio::test]
    async fn gives_each_event_an_id_of_its_own_in_the_order_it_stored_them() {
        let dir = tempfile::tempdir().unwrap();

        let log = log_with(dir.path(), &[escalated(1), escalated(1)]).await;

        let ids: Vec<uuid::Uuid> = lines(log.path())
            .iter()
            .map(|l| l["id"].as_str().unwrap().parse().unwrap())
            .collect();
        assert!(ids[0] < ids[1], "{ids:?}");
        assert_eq!(ids[0].get_version_num(), 7);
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
        drop(log_with(dir.path(), &[escalated(1)]).await);
        let log = JsonlEventLog::in_state_dir(dir.path()).await.unwrap();

        log.append(&escalated(2)).await.unwrap();

        assert_eq!(lines(log.path()).len(), 2);
    }

    #[tokio::test]
    async fn ends_a_line_a_crash_left_unfinished_before_appending() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(JsonlEventLog::FILE_NAME);
        std::fs::write(&path, "{\"specversion\":\"1.0\",\"id").unwrap();
        let log = JsonlEventLog::open(&path).await.unwrap();

        log.append(&escalated(1)).await.unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content.lines().count(), 2);
        let last: Event = serde_json::from_str(content.lines().last().unwrap()).unwrap();
        assert_eq!(last.payload, Payload::Known(escalated(1).kind));
    }

    #[tokio::test]
    async fn tells_the_story_of_one_ticket_as_a_filter_on_the_subject() {
        let dir = tempfile::tempdir().unwrap();
        let daily = new_event(DailyBudgetExceeded {
            day: "2026-12-13".parse().unwrap(),
            workspace_id: uuid::Uuid::nil(),
            budget_id: uuid::Uuid::nil(),
            budget_name: "small".into(),
            spending: Spending {
                spent_usd: Usd(50.0),
                limit_usd: Usd(50.0),
            },
        });
        let log = log_with(
            dir.path(),
            &[escalated(1), daily, escalated(2), escalated(1)],
        )
        .await;

        let story = lines(log.path())
            .into_iter()
            .filter(|l| l["subject"] == "ticket/github:acme/shop#1")
            .count();

        assert_eq!(story, 2);
    }

    #[tokio::test]
    async fn refuses_a_path_it_cannot_append_to() {
        let dir = tempfile::tempdir().unwrap();

        let log = JsonlEventLog::open(dir.path()).await;

        assert!(log.is_err());
    }
}
