//! What the puller last read of the repositories, which the scheduler works from.

#[cfg(test)]
mod tests;

use domain::event::Cause;
use domain::observation::{RepositoryObservation, Snapshot};
use domain::repo::RepoRef;
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;

use crate::accounts::{StoreResult, offset, timestamp};
use crate::storable;
use crate::wakeups::Wakeups;

/// The channel each pass kept notifies.
const CHANNEL: &str = "fournil_repository_snapshots";

#[derive(sqlx::FromRow)]
struct SnapshotRow {
    forge: String,
    repository_path: String,
    taken_at: OffsetDateTime,
    cause: Value,
    observation: Option<Value>,
}

/// The snapshots, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Snapshots {
    pool: PgPool,
}

impl Snapshots {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The time on the database's clock, the one the puller and the scheduler share wherever
    /// each runs.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn now(&self) -> StoreResult<Timestamp> {
        let now: OffsetDateTime = sqlx::query_scalar(include_str!("../queries/snapshots/now.sql"))
            .fetch_one(&self.pool)
            .await?;
        Ok(timestamp(now))
    }

    /// Keeps `snapshot` in place of the earlier one, then wakes who listens. Returns the
    /// repositories left out, which no workspace holds.
    ///
    /// # Errors
    ///
    /// The database's: the earlier snapshot stays then.
    pub async fn keep(&self, snapshot: &Snapshot) -> StoreResult<Vec<RepoRef>> {
        let read = snapshot
            .repositories
            .iter()
            .map(|observed| (&observed.repo, Some(observed)));
        let unreachable = snapshot.unreachable.iter().map(|repo| (repo, None));
        let cause = document(&snapshot.cause)?;
        let mut unheld = Vec::new();
        let mut tx = self.pool.begin().await?;
        sqlx::query(include_str!("../queries/snapshots/clear.sql"))
            .execute(&mut *tx)
            .await?;
        for (repo, observation) in read.chain(unreachable) {
            let kept = sqlx::query(include_str!("../queries/snapshots/keep.sql"))
                .bind(&repo.forge.0)
                .bind(&repo.path)
                .bind(offset(snapshot.taken_at))
                .bind(&cause)
                .bind(observation.map(document).transpose()?)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            if kept == 0 {
                unheld.push(repo.clone());
            }
        }
        sqlx::query(include_str!("../queries/snapshots/notify.sql"))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        tracing::debug!(
            taken_at = %snapshot.taken_at,
            repositories = snapshot.repositories.len(),
            unreachable = snapshot.unreachable.len(),
            unheld = unheld.len(),
            "snapshot kept"
        );
        Ok(unheld)
    }

    /// The snapshots whose pass started after `after`, oldest first, one per pass.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn after(&self, after: Timestamp) -> StoreResult<Vec<Snapshot>> {
        let rows: Vec<SnapshotRow> = sqlx::query_as(include_str!("../queries/snapshots/after.sql"))
            .bind(offset(after))
            .fetch_all(&self.pool)
            .await?;
        let mut snapshots: Vec<Snapshot> = Vec::new();
        for row in rows {
            let repo = RepoRef::new(&row.forge, &row.repository_path);
            let taken_at = timestamp(row.taken_at);
            let cause: Cause = match serde_json::from_value(row.cause) {
                Ok(cause) => cause,
                Err(error) => {
                    tracing::warn!(%repo, %error, "skipping a snapshot this build cannot read");
                    continue;
                }
            };
            let mut snapshot = match snapshots.pop() {
                Some(last) if last.taken_at == taken_at && last.cause == cause => last,
                earlier => {
                    snapshots.extend(earlier);
                    Snapshot {
                        cause,
                        ..Snapshot::empty(taken_at)
                    }
                }
            };
            match row.observation.map(serde_json::from_value) {
                Some(Ok::<RepositoryObservation, _>(observed)) => {
                    snapshot.repositories.push(observed);
                }
                Some(Err(error)) => {
                    tracing::warn!(%repo, %error, "this build cannot read the repository's snapshot, its tickets wait");
                    snapshot.unreachable.push(repo);
                }
                None => snapshot.unreachable.push(repo),
            }
            snapshots.push(snapshot);
        }
        Ok(snapshots)
    }

    /// Listens for the snapshots kept from now on.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn wakeups(&self) -> StoreResult<Wakeups> {
        Ok(Wakeups::listen(&self.pool, CHANNEL).await?)
    }
}

fn document(value: &impl Serialize) -> Result<Value, sqlx::Error> {
    serde_json::to_value(value)
        .map(storable)
        .map_err(|error| sqlx::Error::Encode(error.into()))
}
