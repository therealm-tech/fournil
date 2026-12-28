//! What the puller last read of the repositories, which the scheduler works from.

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::io;

use domain::event::Cause;
use domain::observation::{RepositoryObservation, Snapshot};
use domain::repo::RepoRef;
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use sqlx::types::time::OffsetDateTime;
use sqlx::{Acquire, PgConnection, PgPool};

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

/// The most bytes a repository's row may hold. PostgreSQL refuses a `jsonb` over 256 MiB, and
/// closes the connection on a message over 1 GiB, which would lose the whole pass.
const MAX_DOCUMENT: usize = 200 * 1024 * 1024;

/// The snapshots, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Snapshots {
    pool: PgPool,
    max_document: usize,
}

impl Snapshots {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            max_document: MAX_DOCUMENT,
        }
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

    /// Keeps `snapshot` in place of the earlier one, then wakes who listens. A repository no
    /// workspace holds keeps the ids of its tracked tickets alone, so that removing a label
    /// still stops a run left going there. One the database refuses is kept as unreachable:
    /// what a stranger wrote on its issues holds back no other.
    ///
    /// # Errors
    ///
    /// The database's: the earlier snapshot stays then.
    pub async fn keep(&self, snapshot: &Snapshot) -> StoreResult<()> {
        let cause = document(&snapshot.cause)?;
        let mut tx = self.pool.begin().await?;
        let held: BTreeSet<RepoRef> =
            sqlx::query_as::<_, (String, String)>(include_str!("../queries/snapshots/held.sql"))
                .fetch_all(&mut *tx)
                .await?
                .iter()
                .map(|(forge, path)| RepoRef::new(forge, path))
                .collect();
        sqlx::query(include_str!("../queries/snapshots/clear.sql"))
            .execute(&mut *tx)
            .await?;
        for observed in &snapshot.repositories {
            let repo = &observed.repo;
            let observation = if held.contains(repo) {
                document(observed)?
            } else {
                document(&without_text(observed))?
            };
            let size = size(&observation)?;
            let fits = size <= self.max_document;
            if !fits {
                tracing::warn!(%repo, size, max = self.max_document, "the repository holds too much text, its tickets wait");
            }
            let mut savepoint = tx.begin().await?;
            let row = Row {
                repo,
                snapshot,
                cause: &cause,
                observation: fits.then_some(observation),
            };
            match row.insert(&mut savepoint).await {
                Ok(()) => savepoint.commit().await?,
                Err(error @ sqlx::Error::Database(_)) => {
                    tracing::warn!(%repo, %error, "the database refuses what the repository holds, its tickets wait");
                    savepoint.rollback().await?;
                    Row {
                        observation: None,
                        ..row
                    }
                    .insert(&mut tx)
                    .await?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        for repo in &snapshot.unreachable {
            Row {
                repo,
                snapshot,
                cause: &cause,
                observation: None,
            }
            .insert(&mut tx)
            .await?;
        }
        tx.commit().await?;
        // Apart from the snapshot, which a full queue of notifications would refuse with it: the
        // scheduler looks at the table without one, only later.
        if let Err(error) = sqlx::query(include_str!("../queries/snapshots/notify.sql"))
            .execute(&self.pool)
            .await
        {
            tracing::warn!(%error, "cannot wake the scheduler, which looks at the snapshot later");
        }
        tracing::debug!(
            taken_at = %snapshot.taken_at,
            repositories = snapshot.repositories.len(),
            unreachable = snapshot.unreachable.len(),
            "snapshot kept"
        );
        Ok(())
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

/// One repository of a snapshot, as it is stored.
struct Row<'a> {
    repo: &'a RepoRef,
    snapshot: &'a Snapshot,
    cause: &'a Value,
    observation: Option<Value>,
}

impl Row<'_> {
    async fn insert(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        sqlx::query(include_str!("../queries/snapshots/keep.sql"))
            .bind(&self.repo.forge.0)
            .bind(&self.repo.path)
            .bind(offset(self.snapshot.taken_at))
            .bind(self.cause)
            .bind(&self.observation)
            .execute(conn)
            .await
            .map(drop)
    }
}

/// `observed` with every tracked ticket named and none described.
fn without_text(observed: &RepositoryObservation) -> RepositoryObservation {
    let described = observed.tickets.iter().map(|t| t.issue.ticket.clone());
    RepositoryObservation {
        repo: observed.repo.clone(),
        tickets: Vec::new(),
        unreadable: described.chain(observed.unreadable.clone()).collect(),
    }
}

/// The bytes of `document` once written, counted without writing it.
fn size(document: &Value) -> Result<usize, sqlx::Error> {
    let mut count = Count(0);
    serde_json::to_writer(&mut count, document)
        .map_err(|error| sqlx::Error::Encode(error.into()))?;
    Ok(count.0)
}

struct Count(usize);

impl io::Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn document(value: &impl Serialize) -> Result<Value, sqlx::Error> {
    serde_json::to_value(value)
        .map(storable)
        .map_err(|error| sqlx::Error::Encode(error.into()))
}
