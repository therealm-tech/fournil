//! The exceptions to the instance's quotas, which its admins set user by user, and whose quota
//! the runs of each workspace count in.

#[cfg(test)]
mod tests;

use std::num::NonZeroU32;

use domain::workspace::Quota;
use sqlx::PgPool;
use uuid::Uuid;

use crate::accounts::{Page, StoreResult, Window, page};

/// What one user may use in place of the instance's quotas: at least one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaException {
    /// `None` for the instance's own, as for `run_minutes`.
    pub concurrent_runs: Option<NonZeroU32>,
    pub run_minutes: Option<NonZeroU32>,
}

#[derive(sqlx::FromRow)]
struct ExceptionRow {
    user_id: Uuid,
    concurrent_runs: Option<i32>,
    run_minutes: Option<i32>,
    total: i64,
}

/// The exceptions, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Quotas {
    pool: PgPool,
}

impl Quotas {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The exceptions, with the user each is for.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn exceptions(&self, window: Window) -> StoreResult<Page<(Uuid, QuotaException)>> {
        let rows: Vec<ExceptionRow> =
            sqlx::query_as(include_str!("../queries/quotas/exceptions.sql"))
                .bind(window.limit)
                .bind(window.offset)
                .fetch_all(&self.pool)
                .await?;
        Ok(page(rows, |row| {
            let exception = QuotaException {
                concurrent_runs: row.concurrent_runs.and_then(positive),
                run_minutes: row.run_minutes.and_then(positive),
            };
            ((row.user_id, exception), row.total)
        }))
    }

    /// Replaces the user's exception, `false` when there is no such user.
    ///
    /// # Errors
    ///
    /// The database's, for an amount it does not hold or an exception that sets nothing.
    pub async fn set_exception(&self, user: Uuid, exception: QuotaException) -> StoreResult<bool> {
        let set = sqlx::query(include_str!("../queries/quotas/set_exception.sql"))
            .bind(user)
            .bind(exception.concurrent_runs.map(amount))
            .bind(exception.run_minutes.map(amount))
            .execute(&self.pool)
            .await?;
        Ok(set.rows_affected() > 0)
    }

    /// Puts the user back under the instance's quotas.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn delete_exception(&self, user: Uuid) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/quotas/delete_exception.sql"))
            .bind(user)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Whose quota the runs of `workspace` count in: its own when it is gone.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn of_workspace(&self, workspace: Uuid) -> StoreResult<Quota> {
        let row: Option<(Option<i32>, Uuid)> =
            sqlx::query_as(include_str!("../queries/quotas/of_workspace.sql"))
                .bind(workspace)
                .fetch_optional(&self.pool)
                .await?;
        let (concurrent_runs, holder) = row.unwrap_or((None, workspace));
        Ok(Quota {
            holder,
            concurrent_runs: concurrent_runs.and_then(positive),
        })
    }
}

fn amount(amount: NonZeroU32) -> i64 {
    amount.get().into()
}

fn positive(amount: i32) -> Option<NonZeroU32> {
    u32::try_from(amount).ok().and_then(NonZeroU32::new)
}
