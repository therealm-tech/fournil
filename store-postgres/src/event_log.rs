//! The event log: every component appends to one table, and each reader goes through it at its
//! own pace, woken by `LISTEN/NOTIFY`.

#[cfg(test)]
mod tests;

use std::time::Duration;

use domain::event::{Event, EventId, NewEvent};
use domain::ports::event_log::{EventHistory, EventLog, Position};
use domain::ports::{BoxError, PortError, PortResult};
use serde_json::Value;
use sqlx::PgPool;

use crate::accounts::StoreResult;
use crate::storable;
use crate::wakeups::Wakeups;

/// The channel the table's trigger notifies.
const CHANNEL: &str = "fournil_event_log";

/// How long one attempt to append may take, the wait for the other writers included.
const APPEND_TIMEOUT: Duration = Duration::from_secs(10);

/// The most events one read takes.
const PAGE: i64 = 1000;

/// One row of the log.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    pub position: Position,
    /// The CloudEvents document as JSON text, whatever its type: `jsonb` holds numbers and
    /// depths that `serde_json` refuses, and one of them would fail the whole page.
    pub document: String,
}

impl StoredEvent {
    /// `None`, with a warning, for a document that is no event this build can read.
    #[must_use]
    pub fn event(&self) -> Option<Event> {
        match serde_json::from_str(&self.document) {
            Ok(event) => Some(event),
            Err(error) => {
                tracing::warn!(position = self.position.0, %error, "skipping an event that does not read");
                None
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct PgEventLog {
    pool: PgPool,
}

impl PgEventLog {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The next events after `position`, oldest first: empty at the end of the log.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn after(&self, position: Position) -> StoreResult<Vec<StoredEvent>> {
        let rows: Vec<(i64, String)> =
            sqlx::query_as(include_str!("../queries/event_log/after.sql"))
                .bind(position.0)
                .bind(PAGE)
                .fetch_all(&self.pool)
                .await?;
        Ok(stored(rows))
    }

    /// Every event of `types` after `position`, oldest first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn of_types(
        &self,
        position: Position,
        types: &[&str],
    ) -> StoreResult<Vec<StoredEvent>> {
        let rows: Vec<(i64, String)> =
            sqlx::query_as(include_str!("../queries/event_log/after_of_types.sql"))
                .bind(position.0)
                .bind(types)
                .fetch_all(&self.pool)
                .await?;
        Ok(stored(rows))
    }

    /// Listens for what is appended from now on. A reader that must miss nothing calls this
    /// before its first read.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn appends(&self) -> StoreResult<Wakeups> {
        Ok(Wakeups::listen(&self.pool, CHANNEL).await?)
    }

    /// Where `consumer` stands in the log: at its end the first time it is asked, so that a new
    /// consumer does not go through the past.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn cursor(&self, consumer: &str) -> StoreResult<Position> {
        sqlx::query(include_str!("../queries/event_log/start_cursor.sql"))
            .bind(consumer)
            .execute(&self.pool)
            .await?;
        let seq = sqlx::query_scalar(include_str!("../queries/event_log/cursor.sql"))
            .bind(consumer)
            .fetch_one(&self.pool)
            .await?;
        Ok(Position(seq))
    }

    /// Moves `consumer` past `position`. `false` when it already was: the event there was
    /// claimed before, by this process or another.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn claim(&self, consumer: &str, position: Position) -> StoreResult<bool> {
        let moved = sqlx::query(include_str!("../queries/event_log/claim.sql"))
            .bind(consumer)
            .bind(position.0)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(moved == 1)
    }
}

impl PgEventLog {
    /// Stores `document`, unless the log already holds one of its id.
    async fn insert(&self, document: &Value) -> Result<(), BoxError> {
        let insert = sqlx::query(include_str!("../queries/event_log/append.sql"))
            .bind(document)
            .execute(&self.pool);
        tokio::time::timeout(APPEND_TIMEOUT, insert).await??;
        Ok(())
    }
}

/// Whether the server itself answered that it stored nothing.
fn refused(error: &BoxError) -> bool {
    matches!(
        error.downcast_ref::<sqlx::Error>(),
        Some(sqlx::Error::Database(_))
    )
}

fn stored(rows: Vec<(i64, String)>) -> Vec<StoredEvent> {
    rows.into_iter()
        .map(|(seq, document)| StoredEvent {
            position: Position(seq),
            document,
        })
        .collect()
}

impl EventLog for PgEventLog {
    async fn append(&self, event: &NewEvent) -> PortResult<EventId> {
        let event = event.stored(EventId::generate());
        let document = serde_json::to_value(&event).map_err(|e| PortError::Other(e.into()))?;
        let document = storable(document);
        // Again under the same id: a connection lost once the server committed says nothing of
        // the event it stored.
        let appended = match self.insert(&document).await {
            Err(error) if !refused(&error) => {
                tracing::debug!(event_id = %event.id, %error, "appending the event again");
                self.insert(&document).await
            }
            appended => appended,
        };
        appended.map_err(|error| {
            tracing::warn!(event_id = %event.id, event_type = event.type_name(), %error, "cannot append to the event log");
            PortError::Transient(error)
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

impl EventHistory for PgEventLog {
    async fn since(
        &self,
        after: Position,
        types: &'static [&'static str],
    ) -> PortResult<(Vec<Event>, Position)> {
        let rows = self.of_types(after, types).await.map_err(|error| {
            tracing::warn!(%error, "cannot read the event log");
            PortError::Transient(error.into())
        })?;
        let position = rows.last().map_or(after, |row| row.position);
        let events = rows.iter().filter_map(StoredEvent::event).collect();
        Ok((events, position))
    }
}
