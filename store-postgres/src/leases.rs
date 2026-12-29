//! The leases of the runs in flight at the model gateway, which its replicas share: what each
//! run's token may call, what it used and reserved, and its calls under way. A lease lets calls in
//! while a runner follows its run: once it was silent for [`PATIENCE`], every replica refuses them,
//! and the lease stays, for what it used to be recorded. Every change of a lease locks
//! its row before its calls and the day it shares, and touches one day alone, so that no two of
//! them wait for each other.

#[cfg(test)]
mod tests;

use std::future::Future;
use std::io;
use std::time::Duration;

use domain::budget::{Tokens, Usage};
use domain::ports::gateway::{Metered, SharedDay};
use domain::run::Usd;
use sqlx::postgres::{PgListener, PgPoolOptions};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{StoreError, StoreResult, violates};
use crate::credentials::Sealed;
use crate::providers::ProviderKind;
use crate::runs::PATIENCE;

/// Names the run whose usage changed.
const CHANGES: &str = "fournil_gateway_usage";
/// The most tokens one call counts, well past any model's context: the queries cap a run's total
/// at 2^62, which one more call then never takes past what the column holds.
const MOST_TOKENS: i64 = 1 << 56;

pub type TokenDigest = [u8; 32];

/// A run to let in.
#[derive(Debug, Clone, Copy)]
pub struct NewLease<'a> {
    pub run: &'a str,
    pub token: &'a TokenDigest,
    pub kind: ProviderKind,
    pub base_url: Option<&'a str>,
    pub model: &'a str,
    /// The model's prices in JSON, `None` when it has none.
    pub prices: Option<&'a str>,
    pub credential: Option<&'a Sealed>,
    pub budget: Option<Usd>,
    pub day: Option<SharedDay>,
}

/// The lease a call begins under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub run: String,
    pub kind: ProviderKind,
    pub base_url: Option<String>,
    pub model: String,
    pub prices: Option<String>,
    pub credential: Option<Sealed>,
    /// Whether nothing is left for the run to spend.
    pub spent: bool,
}

/// Whether a call begins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Begun {
    Yes(Box<Lease>),
    /// No open run that a runner follows has this token.
    Unknown,
    TooMany,
}

/// Whether a call could reserve what it may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reserved {
    Yes,
    /// The run is closed, no runner follows it, or the call ended.
    Closed,
    Spent,
    /// Calls under way hold what is left.
    Held,
}

/// Whether a call is still under way, or was ended by a close or another replica, which billed
/// what it reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    UnderWay,
    Ended,
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("the run already reaches its model")]
    AlreadyOpen,
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(sqlx::FromRow)]
struct LeaseRow {
    run_id: String,
    provider_kind: String,
    base_url: Option<String>,
    model_name: String,
    prices: Option<String>,
    recipient: Option<Vec<u8>>,
    encapsulated_key: Option<Vec<u8>>,
    ciphertext: Option<Vec<u8>>,
    spent: bool,
}

impl From<LeaseRow> for Lease {
    fn from(row: LeaseRow) -> Self {
        Self {
            run: row.run_id,
            kind: ProviderKind::parse(&row.provider_kind),
            base_url: row.base_url,
            model: row.model_name,
            prices: row.prices,
            credential: row
                .recipient
                .zip(row.encapsulated_key)
                .zip(row.ciphertext)
                .map(|((recipient, encapsulated_key), ciphertext)| Sealed {
                    recipient,
                    encapsulated_key,
                    ciphertext,
                }),
            spent: row.spent,
        }
    }
}

#[derive(sqlx::FromRow)]
struct UsageRow {
    run_id: String,
    used_tokens: i64,
    used_usd: Option<f64>,
    closed: bool,
    spent: bool,
}

impl UsageRow {
    fn metered(&self) -> Metered {
        Metered {
            usage: usage(self.used_tokens, self.used_usd),
            spent: self.spent,
        }
    }
}

fn usage(tokens: i64, usd: Option<f64>) -> Usage {
    Usage {
        tokens: Tokens(tokens.unsigned_abs()),
        cost: usd.map(Usd),
    }
}

fn tokens(tokens: Tokens) -> i64 {
    i64::try_from(tokens.0).map_or(MOST_TOKENS, |tokens| tokens.min(MOST_TOKENS))
}

/// An amount as `numeric` reads it.
fn numeric(amount: Option<Usd>) -> Option<String> {
    amount.map(|usd| usd.0.to_string())
}

/// Which calls of a run end.
#[derive(Clone, Copy)]
enum Which {
    One(Uuid),
    Expired,
    All,
}

/// Fails `query` once `limit` passed: a connection the network dropped without a word would
/// otherwise hold it for minutes.
///
/// # Errors
///
/// The query's, or that it took too long.
pub async fn within<T>(
    limit: Duration,
    query: impl Future<Output = StoreResult<T>>,
) -> StoreResult<T> {
    tokio::time::timeout(limit, query)
        .await
        .unwrap_or_else(|_| {
            let late = io::Error::new(io::ErrorKind::TimedOut, "the database took too long");
            Err(StoreError(sqlx::Error::Io(late)))
        })
}

/// The leases, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Leases {
    pool: PgPool,
}

impl Leases {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The same leases on a pool of their own, connected as they are used, of `connections` at
    /// most, each statement of which the server ends after `limit`, and each transaction idle that
    /// long: one whose client vanished would otherwise lock its rows until TCP gives up on it.
    #[must_use]
    pub fn apart(&self, connections: u32, limit: Duration) -> Self {
        Self {
            pool: PgPoolOptions::new()
                .max_connections(connections)
                .acquire_timeout(limit)
                .connect_lazy_with(crate::limited_options(&self.pool, limit)),
        }
    }

    /// Lets a run in. The day it shares is created by the first run of that day, which starts
    /// it from what the runs already recorded spent.
    ///
    /// # Errors
    ///
    /// [`OpenError::AlreadyOpen`] when the run has a lease, or the database's.
    pub async fn open(&self, lease: NewLease<'_>) -> Result<(), OpenError> {
        let mut tx = self.pool.begin().await.map_err(StoreError)?;
        if let Some(day) = lease.day {
            sqlx::query(include_str!("../queries/leases/open_day.sql"))
                .bind(day.budget)
                .bind(day.day.to_string())
                .bind(numeric(Some(day.limit)))
                .bind(numeric(Some(day.spent)))
                .execute(&mut *tx)
                .await
                .map_err(StoreError)?;
        }
        sqlx::query(include_str!("../queries/leases/open.sql"))
            .bind(lease.run)
            .bind(&lease.token[..])
            .bind(lease.kind.as_str())
            .bind(lease.base_url)
            .bind(lease.model)
            .bind(lease.prices)
            .bind(lease.credential.map(|sealed| &sealed.recipient))
            .bind(lease.credential.map(|sealed| &sealed.encapsulated_key))
            .bind(lease.credential.map(|sealed| &sealed.ciphertext))
            .bind(numeric(lease.budget))
            .bind(lease.day.map(|day| day.budget))
            .bind(lease.day.map(|day| day.day.to_string()))
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                if violates(&error, "gateway_leases_pkey") {
                    OpenError::AlreadyOpen
                } else {
                    OpenError::Store(StoreError(error))
                }
            })?;
        tx.commit().await.map_err(StoreError)?;
        Ok(())
    }

    /// Counts the call `call` of the open run `token` belongs to, which a runner follows, unless
    /// `most` are under way, and ties it to `replica` for `ttl`.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn begin_call(
        &self,
        token: &TokenDigest,
        call: Uuid,
        replica: Uuid,
        ttl: Duration,
        most: i32,
    ) -> StoreResult<Begun> {
        let begun: Option<LeaseRow> =
            sqlx::query_as(include_str!("../queries/leases/begin_call.sql"))
                .bind(&token[..])
                .bind(call)
                .bind(replica)
                .bind(ttl.as_secs_f64())
                .bind(most)
                .bind(PATIENCE.as_secs_f64())
                .fetch_optional(&self.pool)
                .await?;
        if let Some(row) = begun {
            return Ok(Begun::Yes(Box::new(row.into())));
        }
        let open = self.is_open(Some(token), None).await?;
        Ok(if open { Begun::TooMany } else { Begun::Unknown })
    }

    /// Whether the run of this `token`, or this `run`, is open and followed by a runner.
    async fn is_open(&self, token: Option<&TokenDigest>, run: Option<&str>) -> StoreResult<bool> {
        Ok(
            sqlx::query_scalar(include_str!("../queries/leases/is_open.sql"))
                .bind(token.map(|token| &token[..]))
                .bind(run)
                .bind(PATIENCE.as_secs_f64())
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Reserves `reservation` for `call`, unless what the run used and what its calls under way
    /// reserved already spend its budget, or those of every run sharing its day spend that day:
    /// each limit is passed by one call at most.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn reserve(
        &self,
        run: &str,
        call: Uuid,
        reservation: Usage,
    ) -> StoreResult<Reserved> {
        let tokens = tokens(reservation.tokens);
        let usd = numeric(reservation.cost);
        let mut tx = self.pool.begin().await?;
        let lease: Option<(Option<Uuid>, Option<String>)> =
            sqlx::query_as(include_str!("../queries/leases/reserve.sql"))
                .bind(run)
                .bind(tokens)
                .bind(&usd)
                .bind(PATIENCE.as_secs_f64())
                .fetch_optional(&mut *tx)
                .await?;
        let Some((budget, day)) = lease else {
            tx.rollback().await?;
            return self.refusal(run).await;
        };
        if let Some((budget, day)) = budget.zip(day) {
            let shared = sqlx::query(include_str!("../queries/leases/reserve_day.sql"))
                .bind(budget)
                .bind(day)
                .bind(&usd)
                .execute(&mut *tx)
                .await?;
            if shared.rows_affected() == 0 {
                tx.rollback().await?;
                return self.refusal(run).await;
            }
        }
        let reserved = sqlx::query(include_str!("../queries/leases/reserve_call.sql"))
            .bind(call)
            .bind(tokens)
            .bind(&usd)
            .execute(&mut *tx)
            .await?;
        if reserved.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(Reserved::Closed);
        }
        tx.commit().await?;
        Ok(Reserved::Yes)
    }

    async fn refusal(&self, run: &str) -> StoreResult<Reserved> {
        let row = self.rows(&[run.to_owned()]).await?.pop();
        Ok(match row {
            Some(row) if row.closed => Reserved::Closed,
            Some(row) if row.spent => Reserved::Spent,
            Some(_) if self.is_open(None, Some(run)).await? => Reserved::Held,
            None | Some(_) => Reserved::Closed,
        })
    }

    /// Bills the run what `call` used in `total` beyond what it was already billed, out of what
    /// it reserved. Billing the same total twice bills it once.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn charge(&self, run: &str, call: Uuid, total: Usage) -> StoreResult<Standing> {
        let mut tx = self.pool.begin().await?;
        let standing = charge(&mut tx, run, call, total).await?;
        tx.commit().await?;
        Ok(standing)
    }

    /// Ends `call`, billed `total`, and what it still reserves too when `bill_reserved`.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn end_call(
        &self,
        run: &str,
        call: Uuid,
        total: Usage,
        bill_reserved: bool,
    ) -> StoreResult<Standing> {
        let mut tx = self.pool.begin().await?;
        let standing = charge(&mut tx, run, call, total).await?;
        if standing == Standing::UnderWay {
            end_calls(&mut tx, run, Which::One(call), bill_reserved).await?;
        }
        tx.commit().await?;
        Ok(standing)
    }

    /// Keeps the `calls` of `replica` for `ttl` more, and returns those no longer under way.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn renew(
        &self,
        replica: Uuid,
        calls: &[Uuid],
        ttl: Duration,
    ) -> StoreResult<Vec<Uuid>> {
        sqlx::query(include_str!("../queries/leases/renew.sql"))
            .bind(replica)
            .bind(calls)
            .bind(ttl.as_secs_f64())
            .execute(&self.pool)
            .await?;
        let surviving: Vec<Uuid> =
            sqlx::query_scalar(include_str!("../queries/leases/surviving.sql"))
                .bind(calls)
                .fetch_all(&self.pool)
                .await?;
        Ok(calls
            .iter()
            .filter(|call| !surviving.contains(call))
            .copied()
            .collect())
    }

    /// Ends the calls no replica renews, billing what they reserved, and returns how many.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn end_expired(&self) -> StoreResult<i32> {
        let runs: Vec<String> = sqlx::query_scalar(include_str!("../queries/leases/expired.sql"))
            .fetch_all(&self.pool)
            .await?;
        let mut ended = 0;
        for run in runs {
            match self.end_expired_of(&run).await {
                Ok(calls) => ended += calls,
                Err(error) => tracing::warn!(run, %error, "cannot end the run's expired calls"),
            }
        }
        Ok(ended)
    }

    async fn end_expired_of(&self, run: &str) -> StoreResult<i32> {
        let mut tx = self.pool.begin().await?;
        if !lock(&mut tx, run).await? {
            return Ok(0);
        }
        let ended = end_calls(&mut tx, run, Which::Expired, true).await?;
        tx.commit().await?;
        Ok(ended)
    }

    /// What each of `runs` with a lease used so far.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn used(&self, runs: &[String]) -> StoreResult<Vec<(String, Metered)>> {
        let rows = self.rows(runs).await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let metered = row.metered();
                (row.run_id, metered)
            })
            .collect())
    }

    async fn rows(&self, runs: &[String]) -> StoreResult<Vec<UsageRow>> {
        Ok(sqlx::query_as(include_str!("../queries/leases/usage.sql"))
            .bind(runs)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Refuses the run's token from now on; `false` for a run with no lease.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn mark_closed(&self, run: &str) -> StoreResult<bool> {
        let closed = sqlx::query(include_str!("../queries/leases/mark_closed.sql"))
            .bind(run)
            .execute(&self.pool)
            .await?;
        Ok(closed.rows_affected() > 0)
    }

    /// How many calls of the run are under way.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn calls(&self, run: &str) -> StoreResult<i32> {
        let calls: Option<i32> = sqlx::query_scalar(include_str!("../queries/leases/calls.sql"))
            .bind(run)
            .fetch_optional(&self.pool)
            .await?;
        Ok(calls.unwrap_or_default())
    }

    /// Closes the run, bills it what its calls under way reserved, and returns all it used;
    /// `None` for a run with no lease. Settling it again returns the same.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn settle(&self, run: &str) -> StoreResult<Option<Metered>> {
        let mut tx = self.pool.begin().await?;
        if !lock(&mut tx, run).await? {
            return Ok(None);
        }
        sqlx::query(include_str!("../queries/leases/mark_closed.sql"))
            .bind(run)
            .execute(&mut *tx)
            .await?;
        let ended = end_calls(&mut tx, run, Which::All, true).await?;
        let last: UsageRow = sqlx::query_as(include_str!("../queries/leases/usage.sql"))
            .bind([run.to_owned()])
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        if ended > 0 {
            tracing::warn!(
                run,
                calls = ended,
                "the run is closed with calls under way, billed what they reserved"
            );
        }
        Ok(Some(last.metered()))
    }

    /// Settles every run but `active`, as [`Leases::settle`] does, forgets the shared days that
    /// are over, and returns what each run used: `None` for one that cannot be settled, left for
    /// the next time.
    ///
    /// # Errors
    ///
    /// The database's, when it cannot list the runs.
    pub async fn settle_all_but(
        &self,
        active: &[String],
    ) -> StoreResult<Vec<(String, Option<Metered>)>> {
        let runs: Vec<String> = sqlx::query_scalar(include_str!("../queries/leases/others.sql"))
            .bind(active)
            .fetch_all(&self.pool)
            .await?;
        let mut settled = Vec::with_capacity(runs.len());
        for run in runs {
            match self.settle(&run).await {
                Ok(Some(metered)) => settled.push((run, Some(metered))),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(run, %error, "cannot settle the run's lease");
                    settled.push((run, None));
                }
            }
        }
        let forgotten = sqlx::query(include_str!("../queries/leases/forget_days.sql"))
            .execute(&self.pool)
            .await;
        if let Err(error) = forgotten {
            tracing::warn!(%error, "cannot forget the shared days that are over");
        }
        Ok(settled)
    }

    /// Deletes the lease of a run [`Leases::settle`] closed, its credential with it.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn delete(&self, run: &str) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/leases/delete.sql"))
            .bind(run)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Listens to the changes of the runs' usage, on a connection of its own.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn changes(&self) -> StoreResult<Changes> {
        let mut listener = PgListener::connect_with(&self.pool).await?;
        listener.listen(CHANGES).await?;
        Ok(Changes(listener))
    }
}

/// The changes of the runs' usage.
#[derive(Debug)]
pub struct Changes(PgListener);

impl Changes {
    /// Waits for a change; also returns once a lost connection is back, as changes were missed.
    ///
    /// # Errors
    ///
    /// The connection is lost and cannot be made again.
    pub async fn next(&mut self) -> StoreResult<()> {
        self.0.try_recv().await?;
        Ok(())
    }
}

/// Locks the run's lease; `false` when it has none.
async fn lock(tx: &mut Transaction<'_, Postgres>, run: &str) -> StoreResult<bool> {
    let locked = sqlx::query(include_str!("../queries/leases/lock.sql"))
        .bind(run)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(locked.is_some())
}

async fn charge(
    tx: &mut Transaction<'_, Postgres>,
    run: &str,
    call: Uuid,
    total: Usage,
) -> StoreResult<Standing> {
    if !lock(tx, run).await? {
        return Ok(Standing::Ended);
    }
    let charged = sqlx::query(include_str!("../queries/leases/charge.sql"))
        .bind(call)
        .bind(tokens(total.tokens))
        .bind(numeric(total.cost))
        .fetch_optional(&mut **tx)
        .await?;
    Ok(charged.map_or(Standing::Ended, |_| Standing::UnderWay))
}

/// Ends calls of the run, whose lease `tx` locks, and returns how many.
async fn end_calls(
    tx: &mut Transaction<'_, Postgres>,
    run: &str,
    which: Which,
    bill_reserved: bool,
) -> StoreResult<i32> {
    let (one, expired) = match which {
        Which::One(call) => (Some(call), false),
        Which::Expired => (None, true),
        Which::All => (None, false),
    };
    let ended: Option<(i32, Option<String>)> =
        sqlx::query_as(include_str!("../queries/leases/end_calls.sql"))
            .bind(run)
            .bind(one)
            .bind(expired)
            .bind(bill_reserved)
            .fetch_optional(&mut **tx)
            .await?;
    Ok(ended.map_or(0, |(calls, _)| calls))
}
