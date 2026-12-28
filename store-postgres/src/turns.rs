//! Transactions that take turns through an advisory lock.

use sqlx::{PgPool, Postgres, Transaction};

/// Ends the transaction of a client whose machine died without closing the connection, which
/// would otherwise keep its lock until TCP gives up on it, and the wait of the others for it.
const LET_GO: &str =
    "SET LOCAL idle_in_transaction_session_timeout = '5s'; SET LOCAL lock_timeout = '10s'";

/// A transaction whose statements each see what was committed before them, whatever the
/// database's default isolation: the one after the lock must see what its last holder wrote.
pub(crate) async fn begin(pool: &PgPool) -> sqlx::Result<Transaction<'static, Postgres>> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    sqlx::raw_sql(LET_GO).execute(&mut *tx).await?;
    Ok(tx)
}
