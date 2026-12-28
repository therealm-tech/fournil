//! The purges a workspace's deletion leaves for the scheduler's process: one per stay of a repository in
//! the workspace, until what its runs left on disk is erased.

#[cfg(test)]
mod tests;

use jiff::Timestamp;
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{StoreResult, offset, timestamp};

/// A stay of a repository in a deleted workspace, whose runs' files are to be erased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Purge {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub forge: String,
    pub path: String,
    pub attached_at: Timestamp,
    /// When the stay ended: its detachment, or the workspace's deletion.
    pub detached_at: Timestamp,
}

#[derive(sqlx::FromRow)]
struct PurgeRow {
    id: Uuid,
    workspace_id: Uuid,
    forge: String,
    #[sqlx(rename = "repository_path")]
    path: String,
    attached_at: OffsetDateTime,
    detached_at: OffsetDateTime,
}

/// The purges, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Purges {
    pool: PgPool,
}

impl Purges {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The purges not done yet, oldest first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn pending(&self) -> StoreResult<Vec<Purge>> {
        let rows = sqlx::query_as::<_, PurgeRow>(include_str!("../queries/purges/pending.sql"))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| Purge {
                id: row.id,
                workspace_id: row.workspace_id,
                forge: row.forge,
                path: row.path,
                attached_at: timestamp(row.attached_at),
                detached_at: timestamp(row.detached_at),
            })
            .collect())
    }

    /// Marks the purge done at `now`; one done already keeps its time.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn done(&self, id: Uuid, now: Timestamp) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/purges/done.sql"))
            .bind(id)
            .bind(offset(now))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
