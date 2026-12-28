//! How often something may happen over a sliding window, counted in the database, on its clock:
//! the UI's replicas share one count. The caller names each count by a digest.

#[cfg(test)]
mod tests;

use std::time::Duration;

use jiff::SignedDuration;
use sqlx::PgPool;
use uuid::Uuid;

use crate::accounts::{Digest, StoreError, StoreResult};

/// One count an attempt adds to, and the most it holds within the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Count {
    pub key: Digest,
    pub most: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum CountError {
    #[error("a count is at its limit for {0:#}")]
    Full(SignedDuration),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<sqlx::Error> for CountError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

#[derive(Debug, Clone)]
pub struct Limits {
    pool: PgPool,
}

/// The advisory lock of a count: two counts sharing one only wait for each other.
fn lock_id(key: &Digest) -> i64 {
    let (head, _) = key.split_first_chunk().expect("a digest holds 32 bytes");
    i64::from_be_bytes(*head)
}

impl Limits {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Adds one attempt to every count for `window`, or adds nothing when one of them is at its
    /// limit. Attempts made at once on several replicas take turns, so they pass no limit
    /// together.
    ///
    /// # Errors
    ///
    /// [`CountError::Full`] with the longest wait among the counts at their limit, or the
    /// database's.
    pub async fn count(&self, counts: &[Count], window: Duration) -> Result<Uuid, CountError> {
        let keys: Vec<&[u8]> = counts.iter().map(|c| c.key.as_slice()).collect();
        let most: Vec<i64> = counts.iter().map(|c| i64::from(c.most)).collect();
        let mut locks: Vec<i64> = counts.iter().map(|c| lock_id(&c.key)).collect();
        // In one order for all, so that no two attempts wait for each other.
        locks.sort_unstable();
        let mut tx = self.pool.begin().await?;
        // A statement of its own: the next one then sees what the last holder committed.
        sqlx::query(include_str!("../queries/limits/lock.sql"))
            .bind(&locks)
            .execute(&mut *tx)
            .await?;
        let wait: Option<f64> = sqlx::query_scalar(include_str!("../queries/limits/wait.sql"))
            .bind(&keys)
            .bind(&most)
            .fetch_one(&mut *tx)
            .await?;
        if let Some(wait) = wait {
            tx.rollback().await?;
            return Err(CountError::Full(SignedDuration::from_secs_f64(wait)));
        }
        let attempt = Uuid::now_v7();
        sqlx::query(include_str!("../queries/limits/count.sql"))
            .bind(attempt)
            .bind(&keys)
            .bind(window.as_secs_f64())
            .execute(&mut *tx)
            .await?;
        sqlx::query(include_str!("../queries/limits/forget_expired.sql"))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(attempt)
    }

    /// Takes `attempt` back from every count, and empties the count `cleared`.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn take_back(&self, attempt: Uuid, cleared: Option<&Digest>) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        if let Some(key) = cleared {
            // Two that empty one count would each lock rows the other waits for.
            sqlx::query(include_str!("../queries/limits/lock.sql"))
                .bind(vec![lock_id(key)])
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(include_str!("../queries/limits/take_back.sql"))
            .bind(attempt)
            .bind(cleared.map(<[u8; 32]>::as_slice))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
