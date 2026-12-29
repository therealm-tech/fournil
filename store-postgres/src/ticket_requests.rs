//! The tickets people ask the API to open: the web UI files a request and waits for its end, a
//! publisher opens the issue.

#[cfg(test)]
mod tests;

use std::time::Duration;

use domain::ticket::TicketDraft;
use domain::ticket_request::Opening;
use serde::Deserialize as _;
use serde_json::Value;
use sqlx::PgPool;
use tokio::time::Instant;
use uuid::Uuid;

use crate::accounts::StoreResult;
use crate::wakeups::Wakeups;

const FILED: &str = "fournil_ticket_requests";

/// How long a request waits for a publisher before it is withdrawn.
pub const PICKED_UP_WITHIN: Duration = Duration::from_secs(12);

/// How long a publisher may take over a request it started.
pub const OPENED_WITHIN: Duration = Duration::from_secs(45);

/// How often the web UI looks whether its request ended.
const LOOK: Duration = Duration::from_millis(200);

/// How the wait for a request ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waited {
    Ended(Opening),
    /// No publisher took it: it is withdrawn, and never will be opened.
    NotPickedUp,
}

/// A request a publisher started, which no other will.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claimed {
    pub id: Uuid,
    /// The one that asks.
    pub workspace: Uuid,
    pub draft: TicketDraft,
}

#[derive(sqlx::FromRow)]
struct ClaimedRow {
    id: Uuid,
    workspace_id: Uuid,
    draft: Value,
}

/// The requests, on the pool of the database.
#[derive(Debug, Clone)]
pub struct TicketRequests {
    pool: PgPool,
}

impl TicketRequests {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Asks for `draft` on behalf of `workspace`, and waits until a publisher opened it or gave
    /// up.
    ///
    /// # Errors
    ///
    /// The database's, before the request is filed: past that, one that fails leaves the ticket
    /// unconfirmed.
    pub async fn open(&self, workspace: Uuid, draft: &TicketDraft) -> StoreResult<Waited> {
        let id = Uuid::now_v7();
        let document = serde_json::to_value(draft).map_err(|e| sqlx::Error::Encode(e.into()))?;
        sqlx::query(include_str!("../queries/ticket_requests/file.sql"))
            .bind(id)
            .bind(workspace)
            .bind(document)
            .execute(&self.pool)
            .await?;
        let notified = sqlx::query(include_str!("../queries/ticket_requests/notify.sql"))
            .execute(&self.pool)
            .await;
        if let Err(error) = notified {
            tracing::warn!(%error, "cannot wake the publishers for a ticket request");
        }
        Ok(self
            .wait(id, PICKED_UP_WITHIN, OPENED_WITHIN)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(request = %id, %error, "lost track of a ticket request");
                Waited::Ended(Opening::Unconfirmed)
            }))
    }

    async fn wait(
        &self,
        id: Uuid,
        picked_up_within: Duration,
        opened_within: Duration,
    ) -> StoreResult<Waited> {
        if let Some(opening) = self.ended(id, picked_up_within).await? {
            return Ok(Waited::Ended(opening));
        }
        let withdrawn = sqlx::query(include_str!("../queries/ticket_requests/withdraw.sql"))
            .bind(id)
            .execute(&self.pool)
            .await?;
        if withdrawn.rows_affected() > 0 {
            return Ok(Waited::NotPickedUp);
        }
        let opening = self.ended(id, opened_within).await?;
        Ok(Waited::Ended(opening.unwrap_or(Opening::Unconfirmed)))
    }

    /// How the request ended, its row deleted then; `None` when it has not within `limit`.
    async fn ended(&self, id: Uuid, limit: Duration) -> StoreResult<Option<Opening>> {
        let until = Instant::now() + limit;
        loop {
            let row: Option<Option<Value>> =
                sqlx::query_scalar(include_str!("../queries/ticket_requests/opening.sql"))
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await?;
            match row {
                Some(Some(opening)) => {
                    let forgotten =
                        sqlx::query(include_str!("../queries/ticket_requests/forget.sql"))
                            .bind(id)
                            .execute(&self.pool)
                            .await;
                    if let Err(error) = forgotten {
                        tracing::debug!(request = %id, %error, "cannot delete a request that ended");
                    }
                    let opening = Opening::deserialize(&opening)
                        .map_err(|error| sqlx::Error::Decode(error.into()))?;
                    return Ok(Some(opening));
                }
                // Its workspace was deleted meanwhile.
                None => return Ok(Some(Opening::Unconfirmed)),
                Some(None) if Instant::now() >= until => return Ok(None),
                Some(None) => tokio::time::sleep(LOOK).await,
            }
        }
    }

    /// Starts the oldest request someone still waits for, of a workspace that has none under way.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn claim(&self) -> StoreResult<Option<Claimed>> {
        loop {
            let row: Option<ClaimedRow> =
                sqlx::query_as(include_str!("../queries/ticket_requests/claim.sql"))
                    .bind(PICKED_UP_WITHIN.as_secs_f64())
                    .bind(OPENED_WITHIN.as_secs_f64())
                    .fetch_optional(&self.pool)
                    .await?;
            let Some(row) = row else { return Ok(None) };
            match TicketDraft::deserialize(&row.draft) {
                Ok(draft) => {
                    return Ok(Some(Claimed {
                        id: row.id,
                        workspace: row.workspace_id,
                        draft,
                    }));
                }
                Err(error) => {
                    tracing::warn!(request = %row.id, %error, "this build cannot read the ticket request");
                    self.finish(row.id, &Opening::Unavailable).await?;
                }
            }
        }
    }

    /// Tells who asked how the request ended.
    ///
    /// # Errors
    ///
    /// The database's: the web UI then answers that the ticket is unconfirmed.
    pub async fn finish(&self, id: Uuid, opening: &Opening) -> StoreResult<()> {
        let opening = serde_json::to_value(opening).map_err(|e| sqlx::Error::Encode(e.into()))?;
        sqlx::query(include_str!("../queries/ticket_requests/finish.sql"))
            .bind(id)
            .bind(opening)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Deletes the requests nobody came back for.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn forget_old(&self) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/ticket_requests/forget_old.sql"))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Listens for the requests filed from now on.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn filed(&self) -> StoreResult<Wakeups> {
        Ok(Wakeups::listen(&self.pool, FILED).await?)
    }
}
