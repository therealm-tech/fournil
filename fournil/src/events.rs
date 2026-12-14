//! The event log the components append to, which hands each stored event to the notifier.

use std::sync::Arc;

use domain::event::{EventId, NewEvent};
use domain::ports::PortResult;
use domain::ports::event_log::EventLog;
use domain::ports::notifier::Notifier;
use event_log_jsonl::JsonlEventLog;

/// Appends to the log, then notifies: an event the log could not store is not sent either.
pub struct Events<N> {
    log: Arc<JsonlEventLog>,
    notifier: Arc<N>,
}

impl<N> Clone for Events<N> {
    fn clone(&self) -> Self {
        Self {
            log: Arc::clone(&self.log),
            notifier: Arc::clone(&self.notifier),
        }
    }
}

impl<N: Notifier> Events<N> {
    pub fn new(log: JsonlEventLog, notifier: N) -> Self {
        Self {
            log: Arc::new(log),
            notifier: Arc::new(notifier),
        }
    }
}

impl<N: Notifier> EventLog for Events<N> {
    /// A failed notification is not the log's failure: the notifier is best-effort and has
    /// already reported it.
    async fn append(&self, event: &NewEvent) -> PortResult<EventId> {
        let id = self.log.append(event).await?;
        let stored = event.stored(id);
        if let Err(error) = self.notifier.notify(&stored).await {
            tracing::debug!(event_id = %id, event_type = stored.type_name(), %error, "event logged, not notified");
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use domain::event::{Cause, Event, Source, TicketEscalated};
    use domain::ports::PortError;
    use domain::ports::notifier::MockNotifier;
    use domain::repo::RepoRef;
    use domain::ticket::{IssueNumber, TicketId};

    use super::*;

    fn escalated() -> NewEvent {
        let ticket = TicketId {
            repo: RepoRef::new("github", "acme/shop"),
            issue: IssueNumber(7),
        };
        NewEvent::new(
            Source::Scheduler,
            "2026-12-13T10:00:00Z".parse().unwrap(),
            &Cause::start(),
            TicketEscalated {
                ticket: (&ticket).into(),
                run_id: None,
                reason: "attempts spent".into(),
            },
        )
    }

    async fn log(dir: &std::path::Path) -> JsonlEventLog {
        JsonlEventLog::in_state_dir(dir).await.unwrap()
    }

    fn logged(dir: &std::path::Path) -> Vec<Event> {
        std::fs::read_to_string(dir.join(JsonlEventLog::FILE_NAME))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn notifies_the_event_it_logged_under_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut notifier = MockNotifier::new();
        let kept = Arc::clone(&seen);
        notifier.expect_notify().returning(move |event| {
            kept.lock().unwrap().push(event.clone());
            Box::pin(async { Ok(()) })
        });
        let events = Events::new(log(dir.path()).await, notifier);

        events.append(&escalated()).await.unwrap();

        assert_eq!(*seen.lock().unwrap(), logged(dir.path()));
    }

    #[tokio::test]
    async fn keeps_the_event_logged_when_the_notification_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut notifier = MockNotifier::new();
        notifier
            .expect_notify()
            .returning(|_| Box::pin(async { Err(PortError::Denied("webhook gone".into())) }));
        let events = Events::new(log(dir.path()).await, notifier);

        let appended = events.append(&escalated()).await;

        assert!(appended.is_ok());
        assert_eq!(logged(dir.path()).len(), 1);
    }
}
