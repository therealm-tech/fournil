//! Hands the notifier what the event log gains, apart from whoever appends to it.

use domain::ports::notifier::Notifier;
use store_postgres::accounts::StoreResult;
use store_postgres::event_log::{PgEventLog, StoredEvent};
use store_postgres::wakeups::Wakeups;
use tokio_util::sync::CancellationToken;

/// The notifier's cursor in the log.
const CONSUMER: &str = "notifier";

pub struct Notifications<N> {
    log: PgEventLog,
    appends: Wakeups,
    notifier: N,
}

impl<N: Notifier> Notifications<N> {
    /// Starts from where the last instance stopped, or from the end of the log when there was
    /// none.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn new(log: PgEventLog, notifier: N) -> StoreResult<Self> {
        let appends = log.appends().await?;
        log.cursor(CONSUMER).await?;
        Ok(Self {
            log,
            appends,
            notifier,
        })
    }

    /// Notifies until `stop`, then ends once the event under way is sent: the next instance
    /// goes on from there.
    pub async fn run(mut self, stop: CancellationToken) {
        while !stop.is_cancelled() {
            match self.catch_up(&stop).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => tracing::warn!(%error, "cannot read what to notify"),
            }
            tokio::select! {
                () = stop.cancelled() => {}
                _ = self.appends.wait() => {}
            }
        }
    }

    /// Whether there was anything to read.
    async fn catch_up(&self, stop: &CancellationToken) -> StoreResult<bool> {
        let cursor = self.log.cursor(CONSUMER).await?;
        let events = self.log.after(cursor).await?;
        let any = !events.is_empty();
        for event in events {
            if stop.is_cancelled() {
                break;
            }
            self.notify(event).await?;
        }
        Ok(any)
    }

    /// Claims the event before it is sent: a crash in between loses that notification, where
    /// claiming it afterwards would send it again, as often as the claim fails.
    async fn notify(&self, stored: StoredEvent) -> StoreResult<()> {
        if !self.log.claim(CONSUMER, stored.position).await? {
            return Ok(());
        }
        let Some(event) = stored.event() else {
            return Ok(());
        };
        // The notifier is best-effort and has already reported the failure.
        if let Err(error) = self.notifier.notify(&event).await {
            tracing::debug!(event_id = %event.id, event_type = event.type_name(), %error, "event logged, not notified");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use domain::config::Component;
    use domain::event::{Event, EventId};
    use domain::ports::PortError;
    use domain::ports::event_log::EventLog as _;
    use domain::ports::notifier::MockNotifier;
    use sqlx::PgPool;
    use store_postgres::testing::as_component;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
    use tokio::task::JoinHandle;

    use super::*;
    use crate::testing::escalated;

    async fn log(pool: &PgPool) -> PgEventLog {
        PgEventLog::new(as_component(pool, Component::Scheduler).await)
    }

    /// A notifier that hands over what it is asked to send, and fails when `failing`.
    fn notifier(failing: bool) -> (MockNotifier, UnboundedReceiver<Event>) {
        let (sent, received) = unbounded_channel();
        let mut notifier = MockNotifier::new();
        notifier.expect_notify().returning(move |event| {
            sent.send(event.clone()).unwrap();
            Box::pin(std::future::ready(if failing {
                Err(PortError::Denied("webhook gone".into()))
            } else {
                Ok(())
            }))
        });
        (notifier, received)
    }

    async fn started(
        log: &PgEventLog,
        notifier: MockNotifier,
    ) -> (CancellationToken, JoinHandle<()>) {
        let stop = CancellationToken::new();
        let notifications = Notifications::new(log.clone(), notifier).await.unwrap();
        let running = tokio::spawn(notifications.run(stop.clone()));
        (stop, running)
    }

    async fn next(received: &mut UnboundedReceiver<Event>) -> EventId {
        tokio::time::timeout(Duration::from_secs(20), received.recv())
            .await
            .expect("no notification")
            .unwrap()
            .id
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn notifies_an_event_once_it_is_in_the_log(pool: PgPool) {
        let log = log(&pool).await;
        let (notifier, mut received) = notifier(false);
        let (_stop, _running) = started(&log, notifier).await;

        let id = log.append(&escalated(1)).await.unwrap();

        assert_eq!(next(&mut received).await, id);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn goes_on_with_the_next_event_when_a_notification_fails(pool: PgPool) {
        let log = log(&pool).await;
        let (notifier, mut received) = notifier(true);
        let (_stop, _running) = started(&log, notifier).await;

        let first = log.append(&escalated(1)).await;
        let second = log.append(&escalated(2)).await;

        let notified = [next(&mut received).await, next(&mut received).await];
        assert_eq!(notified, [first.unwrap(), second.unwrap()]);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn appends_without_waiting_for_a_notification(pool: PgPool) {
        let log = log(&pool).await;
        let mut notifier = MockNotifier::new();
        notifier
            .expect_notify()
            .returning(|_| Box::pin(std::future::pending()));
        let (_stop, _running) = started(&log, notifier).await;
        log.append(&escalated(1)).await.unwrap();

        let appended =
            tokio::time::timeout(Duration::from_secs(20), log.append(&escalated(2))).await;

        assert!(matches!(appended, Ok(Ok(_))), "{appended:?}");
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn starts_again_after_the_last_event_the_earlier_instance_notified(pool: PgPool) {
        let log = log(&pool).await;
        let (first, mut received) = notifier(false);
        let (stop, running) = started(&log, first).await;
        log.append(&escalated(1)).await.unwrap();
        next(&mut received).await;
        stop.cancel();
        running.await.unwrap();
        let while_stopped = log.append(&escalated(2)).await.unwrap();
        let (second, mut received) = notifier(false);

        let (_stop, _running) = started(&log, second).await;

        assert_eq!(next(&mut received).await, while_stopped);
    }
}
