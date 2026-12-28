//! How the pullers share the workspaces: each shows it is alive, takes its part before a pass,
//! and hands over what it read of that part alone.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use domain::repo::RepoRef;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::accounts::StoreResult;
use crate::providers::references;

/// Serialises the pullers that take or give up workspaces: two that share them at once would
/// each count without the other.
const LOCK: i64 = 0x0066_6f75_7270_756c;

/// How often a puller shows it is alive.
pub const BEAT: Duration = Duration::from_secs(5);

/// How long a puller may be silent before the others take its workspaces.
const PATIENCE: Duration = Duration::from_secs(30);

/// One puller among those of the database, and the workspaces it holds.
#[derive(Debug, Clone)]
pub struct Share {
    pool: PgPool,
    id: Uuid,
    patience: Duration,
}

impl Share {
    /// A puller that holds nothing until its first [`Share::take`].
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            id: Uuid::now_v7(),
            patience: PATIENCE,
        }
    }

    /// Takes this puller's part of the workspaces that manage a repository, gives up what exceeds
    /// it, and returns the workspaces it holds then. To be called between two passes: another
    /// puller reads at once what this one gives up. What was kept of the repositories no workspace
    /// manages any more is forgotten.
    ///
    /// # Errors
    ///
    /// The database's: the puller holds what it held then.
    pub async fn take(&self) -> StoreResult<BTreeSet<Uuid>> {
        match self.try_take().await {
            // The workspace was deleted since it was listed.
            Err(error) if references(&error.0, "puller_workspaces_workspace_id_fkey") => {
                self.try_take().await
            }
            taken => taken,
        }
    }

    async fn try_take(&self) -> StoreResult<BTreeSet<Uuid>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(include_str!("../queries/pullers/lock.sql"))
            .bind(LOCK)
            .execute(&mut *tx)
            .await?;
        sqlx::query(include_str!("../queries/pullers/show.sql"))
            .bind(self.id)
            .execute(&mut *tx)
            .await?;
        let gone = sqlx::query(include_str!("../queries/pullers/reap.sql"))
            .bind(self.patience.as_secs_f64())
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if gone > 0 {
            tracing::info!(
                pullers = gone,
                "freed the workspaces of pullers gone silent"
            );
        }
        let alive: Vec<Uuid> = sqlx::query_scalar(include_str!("../queries/pullers/alive.sql"))
            .fetch_all(&mut *tx)
            .await?;
        let workspaces: Vec<Uuid> =
            sqlx::query_scalar(include_str!("../queries/pullers/workspaces.sql"))
                .fetch_all(&mut *tx)
                .await?;
        let leases: BTreeMap<Uuid, Uuid> =
            sqlx::query_as::<_, (Uuid, Uuid)>(include_str!("../queries/pullers/leases.sql"))
                .fetch_all(&mut *tx)
                .await?
                .into_iter()
                .collect();
        let change = change(self.id, &alive, &workspaces, &leases);
        for workspace in &change.give_up {
            sqlx::query(include_str!("../queries/pullers/give_up.sql"))
                .bind(self.id)
                .bind(workspace)
                .execute(&mut *tx)
                .await?;
        }
        for workspace in &change.take {
            sqlx::query(include_str!("../queries/pullers/take.sql"))
                .bind(workspace)
                .bind(self.id)
                .execute(&mut *tx)
                .await?;
        }
        for forget in [
            include_str!("../queries/snapshots/forget.sql"),
            include_str!("../queries/observations/forget.sql"),
        ] {
            sqlx::query(forget).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        if !change.give_up.is_empty() || !change.take.is_empty() {
            tracing::info!(
                puller = %self.id,
                pullers = alive.len(),
                taken = change.take.len(),
                given_up = change.give_up.len(),
                held = change.held.len(),
                "the puller's workspaces changed"
            );
        }
        Ok(change.held)
    }

    /// Shows the others that this puller is alive.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn renew(&self) -> StoreResult<()> {
        let renewed = sqlx::query(include_str!("../queries/pullers/renew.sql"))
            .bind(self.id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        tracing::trace!(puller = %self.id, held = renewed == 1, "shown alive");
        Ok(())
    }

    /// Frees the workspaces at once, for the pullers that stay.
    ///
    /// # Errors
    ///
    /// The database's: the others take them once this puller has been silent for long enough.
    pub async fn leave(&self) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/pullers/leave.sql"))
            .bind(self.id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Among `repositories`, those a workspace of this puller manages, which it holds until the
    /// transaction of `conn` ends. `None` when the others took it for dead.
    pub(crate) async fn hold(
        &self,
        conn: &mut PgConnection,
        repositories: &[RepoRef],
    ) -> StoreResult<Option<BTreeSet<RepoRef>>> {
        let alive: Option<Uuid> = sqlx::query_scalar(include_str!("../queries/pullers/hold.sql"))
            .bind(self.id)
            .fetch_optional(&mut *conn)
            .await?;
        if alive.is_none() {
            return Ok(None);
        }
        let (forges, paths): (Vec<_>, Vec<_>) = repositories
            .iter()
            .map(|repo| (repo.forge.0.as_str(), repo.path.as_str()))
            .unzip();
        let rows: Vec<(String, String)> =
            sqlx::query_as(include_str!("../queries/pullers/repositories.sql"))
                .bind(self.id)
                .bind(forges)
                .bind(paths)
                .fetch_all(conn)
                .await?;
        let held = rows.iter().map(|(forge, path)| RepoRef::new(forge, path));
        Ok(Some(held.collect()))
    }
}

/// What a puller changes to hold its part.
#[derive(Debug, Default, PartialEq, Eq)]
struct Change {
    give_up: Vec<Uuid>,
    take: Vec<Uuid>,
    /// What it holds once done.
    held: BTreeSet<Uuid>,
}

/// Shares `workspaces` evenly between the pullers `alive`, in the order of their ids for what does
/// not divide: `puller` keeps what it holds up to its part, and takes only what nobody holds.
fn change(
    puller: Uuid,
    alive: &[Uuid],
    workspaces: &[Uuid],
    leases: &BTreeMap<Uuid, Uuid>,
) -> Change {
    let pullers = alive.len().max(1);
    let rank = alive.iter().filter(|id| **id < puller).count();
    let part = workspaces.len() / pullers + usize::from(rank < workspaces.len() % pullers);
    let known: BTreeSet<_> = workspaces.iter().collect();
    let (mine, mut give_up): (Vec<_>, Vec<_>) = leases
        .iter()
        .filter(|(_, holder)| **holder == puller)
        .map(|(workspace, _)| *workspace)
        .partition(|workspace| known.contains(workspace));
    give_up.extend(mine.iter().skip(part));
    let take: Vec<_> = workspaces
        .iter()
        .filter(|workspace| !leases.contains_key(workspace))
        .take(part.saturating_sub(mine.len()))
        .copied()
        .collect();
    let held = mine.iter().take(part).chain(&take).copied().collect();
    Change {
        give_up,
        take,
        held,
    }
}
