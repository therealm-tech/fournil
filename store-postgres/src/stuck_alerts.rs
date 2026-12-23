//! The blocked tickets `ticket.stuck` was sent for, so that it goes out once per time a ticket
//! is blocked, restarts included.

#[cfg(test)]
mod tests;

use domain::ticket::TicketId;
use jiff::Timestamp;
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;

use crate::accounts::{StoreResult, offset, timestamp};

#[derive(Debug, Clone)]
pub struct StuckAlerts {
    pool: PgPool,
}

impl StuckAlerts {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Since when `ticket` was blocked at its last alert.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn last(&self, ticket: &TicketId) -> StoreResult<Option<Timestamp>> {
        let since: Option<OffsetDateTime> =
            sqlx::query_scalar(include_str!("../queries/stuck_alerts/last.sql"))
                .bind(&ticket.repo.forge.0)
                .bind(&ticket.repo.path)
                .bind(ticket.issue.0.cast_signed())
                .fetch_optional(&self.pool)
                .await?;
        Ok(since.map(timestamp))
    }

    /// Replaces the ticket's earlier alert.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn record(&self, ticket: &TicketId, blocked_since: Timestamp) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/stuck_alerts/record.sql"))
            .bind(&ticket.repo.forge.0)
            .bind(&ticket.repo.path)
            .bind(ticket.issue.0.cast_signed())
            .bind(offset(blocked_since))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
