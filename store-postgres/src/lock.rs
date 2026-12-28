//! The instance lock: a PostgreSQL advisory lock held by the session of a connection of its
//! own, so that it lasts exactly as long as that connection.

use std::future::Future;
use std::time::Duration;

use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

/// "fournil" in ASCII. An advisory lock is scoped to its database, so instances on two
/// databases of one server never meet.
const KEY: i64 = 0x0066_6f75_726e_696c;

/// Has the server end the session about 20 seconds after the network or the machine of this
/// instance went away. Left to the system's defaults, it keeps the lock for hours, and the
/// instance in reserve waits as long. This instance sees the lock lost well before.
const OUTLIVES_NO_NETWORK: &str = "SELECT \
     set_config('tcp_keepalives_idle', '5', false), \
     set_config('tcp_keepalives_interval', '5', false), \
     set_config('tcp_keepalives_count', '3', false), \
     set_config('tcp_user_timeout', '20000', false)";

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("cannot take the instance lock")]
    Database(#[source] sqlx::Error),
    #[error("the database did not answer within {0:?}")]
    Timeout(Duration),
}

/// How the connection holding the lock is watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heartbeat {
    /// The time between two checks of the connection, and between two attempts to take the
    /// lock again once it is lost.
    pub every: Duration,
    /// How long a check may take before the connection counts as lost.
    pub timeout: Duration,
}

impl Default for Heartbeat {
    fn default() -> Self {
        Self {
            every: Duration::from_secs(1),
            timeout: Duration::from_secs(5),
        }
    }
}

/// Whether this instance holds the lock, as last checked.
#[derive(Debug, Clone)]
pub struct Lease(watch::Receiver<bool>);

impl Lease {
    #[must_use]
    pub fn is_held(&self) -> bool {
        *self.0.borrow()
    }

    /// Whether the lock was lost since the last call, taken again or not: another instance may
    /// have held it.
    pub fn was_lost(&mut self) -> bool {
        // A closed channel is a lock released.
        let changed = self.0.has_changed().unwrap_or(true);
        self.0.mark_unchanged();
        changed
    }

    /// Completes once the lock is held, at once when it is, and never once it is released.
    pub async fn held(&mut self) {
        if self.0.wait_for(|held| *held).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl From<watch::Receiver<bool>> for Lease {
    fn from(held: watch::Receiver<bool>) -> Self {
        Self(held)
    }
}

/// The lock, held until [`InstanceLock::release`] or drop. When its connection drops, the
/// lease reads lost until a new connection takes the lock again.
#[derive(Debug)]
pub struct InstanceLock {
    lease: Lease,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl InstanceLock {
    /// Takes the lock on a new connection to `options`' database; `None` when another session
    /// holds it.
    ///
    /// # Errors
    ///
    /// Why the database could not be asked.
    pub async fn try_acquire(
        options: PgConnectOptions,
        heartbeat: Heartbeat,
    ) -> Result<Option<Self>, LockError> {
        let connection = try_lock(&options, heartbeat.timeout).await?;
        Ok(connection.map(|connection| Self::held(connection, options, heartbeat)))
    }

    /// Takes the lock like [`InstanceLock::try_acquire`], as soon as no other session holds it;
    /// `None` when `stop` is cancelled first. A database that does not answer is asked again.
    pub async fn wait(
        options: PgConnectOptions,
        heartbeat: Heartbeat,
        stop: &CancellationToken,
    ) -> Option<Self> {
        info!("another instance holds the instance lock, waiting for it to stop");
        let connection = take_once_free(&options, heartbeat, stop).await?;
        Some(Self::held(connection, options, heartbeat))
    }

    fn held(connection: PgConnection, options: PgConnectOptions, heartbeat: Heartbeat) -> Self {
        info!("instance lock taken");
        let (held, lease) = watch::channel(true);
        let stop = CancellationToken::new();
        let task = tokio::spawn(keep(connection, options, heartbeat, held, stop.clone()));
        Self {
            lease: Lease(lease),
            stop,
            task,
        }
    }

    #[must_use]
    pub fn lease(&self) -> Lease {
        self.lease.clone()
    }

    /// Closes the connection, which frees the lock for the next instance.
    pub async fn release(mut self) {
        self.stop.cancel();
        if let Err(error) = (&mut self.task).await {
            warn!(%error, "the instance lock's task failed");
        }
        info!("instance lock released");
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// A connection whose session holds the lock, or `None` when another session does.
async fn try_lock(
    options: &PgConnectOptions,
    timeout: Duration,
) -> Result<Option<PgConnection>, LockError> {
    within(timeout, async {
        let mut connection = PgConnection::connect_with(options).await?;
        let taken: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(KEY)
            .fetch_one(&mut connection)
            .await?;
        if taken {
            sqlx::query(OUTLIVES_NO_NETWORK)
                .execute(&mut connection)
                .await?;
            return Ok(Some(connection));
        }
        connection.close().await?;
        Ok(None)
    })
    .await
}

async fn within<T>(
    timeout: Duration,
    work: impl Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, LockError> {
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| LockError::Timeout(timeout))?
        .map_err(LockError::Database)
}

/// Checks the connection every beat; once it fails, reports the lock lost and takes it again
/// on a new connection as soon as no other session holds it.
async fn keep(
    mut connection: PgConnection,
    options: PgConnectOptions,
    heartbeat: Heartbeat,
    held: watch::Sender<bool>,
    stop: CancellationToken,
) {
    loop {
        let Some(error) = watch_connection(&mut connection, heartbeat, &stop).await else {
            if let Err(error) = within(heartbeat.timeout, connection.close()).await {
                debug!(%error, "cannot close the instance lock's connection");
            }
            return;
        };
        drop(connection);
        held.send_replace(false);
        warn!(%error, "instance lock lost: no run starts until it is held again");
        let Some(again) = take_once_free(&options, heartbeat, &stop).await else {
            return;
        };
        connection = again;
        held.send_replace(true);
        info!("instance lock held again");
    }
}

/// Why the connection was lost, or `None` once asked to stop.
async fn watch_connection(
    connection: &mut PgConnection,
    heartbeat: Heartbeat,
    stop: &CancellationToken,
) -> Option<LockError> {
    loop {
        tokio::select! {
            () = stop.cancelled() => return None,
            () = tokio::time::sleep(heartbeat.every) => {}
        }
        if let Err(error) = within(heartbeat.timeout, connection.ping()).await {
            return Some(error);
        }
    }
}

/// Asks for the lock at each beat, until no other session holds it.
async fn take_once_free(
    options: &PgConnectOptions,
    heartbeat: Heartbeat,
    stop: &CancellationToken,
) -> Option<PgConnection> {
    loop {
        tokio::select! {
            () = stop.cancelled() => return None,
            () = tokio::time::sleep(heartbeat.every) => {}
        }
        match try_lock(options, heartbeat.timeout).await {
            Ok(Some(connection)) => return Some(connection),
            Ok(None) => debug!("another session holds the instance lock"),
            Err(error) => debug!(%error, "cannot take the instance lock again"),
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlx::pool::PoolConnection;
    use sqlx::{AssertSqlSafe, PgPool, Postgres};

    use super::*;

    const BRISK: Heartbeat = Heartbeat {
        every: Duration::from_millis(50),
        timeout: Duration::from_secs(5),
    };

    fn options(pool: &PgPool) -> PgConnectOptions {
        (*pool.connect_options()).clone()
    }

    const IN_THIS_DATABASE: &str = "locktype = 'advisory' AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";

    /// Queues another session on the lock, then ends the session holding it, as a server
    /// restart or a dropped network would: the queued session gets the lock before the
    /// instance can reconnect.
    async fn take_over(pool: &PgPool) -> PoolConnection<Postgres> {
        let mut other = pool.acquire().await.unwrap();
        let queued = tokio::spawn(async move {
            sqlx::query("SELECT pg_advisory_lock($1)")
                .bind(KEY)
                .execute(&mut *other)
                .await
                .unwrap();
            other
        });
        while count_locks(pool, "NOT granted").await == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        sqlx::query(AssertSqlSafe(format!(
            "SELECT pg_terminate_backend(pid) FROM pg_locks WHERE {IN_THIS_DATABASE} AND granted"
        )))
        .execute(pool)
        .await
        .unwrap();
        queued.await.unwrap()
    }

    async fn count_locks(pool: &PgPool, condition: &str) -> i64 {
        sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT count(*) FROM pg_locks WHERE {IN_THIS_DATABASE} AND {condition}"
        )))
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn until(lease: &mut Lease, held: bool) {
        tokio::time::timeout(Duration::from_secs(10), lease.0.wait_for(|h| *h == held))
            .await
            .unwrap_or_else(|_| panic!("the lease never read held = {held}"))
            .unwrap();
    }

    /// Takes the lock, once it is free.
    async fn acquired(pool: &PgPool) -> InstanceLock {
        let never = CancellationToken::new();
        let waiting = InstanceLock::wait(options(pool), BRISK, &never);
        tokio::time::timeout(Duration::from_secs(10), waiting)
            .await
            .expect("the lock never got free")
            .unwrap()
    }

    /// A second instance asks for the lock for a while, then stops.
    async fn waits_in_vain(pool: &PgPool) -> bool {
        let stop = CancellationToken::new();
        let waiting = InstanceLock::wait(options(pool), BRISK, &stop);
        let stopping = async {
            tokio::time::sleep(BRISK.every * 10).await;
            stop.cancel();
        };
        let (second, ()) = tokio::join!(waiting, stopping);
        second.is_none()
    }

    #[sqlx::test]
    async fn keeps_a_second_instance_waiting_until_it_stops(pool: PgPool) {
        let _first = acquired(&pool).await;

        let waited = waits_in_vain(&pool).await;

        assert!(waited, "two instances hold the lock");
    }

    #[sqlx::test]
    async fn refuses_the_lock_another_instance_holds(pool: PgPool) {
        let _first = acquired(&pool).await;

        let second = InstanceLock::try_acquire(options(&pool), BRISK).await;

        assert!(second.unwrap().is_none());
    }

    #[sqlx::test]
    async fn gives_the_lock_to_the_instance_waiting_once_released(pool: PgPool) {
        let first = acquired(&pool).await;
        let second = tokio::spawn({
            let pool = pool.clone();
            async move { acquired(&pool).await }
        });
        tokio::time::sleep(BRISK.every * 3).await;

        first.release().await;

        assert!(second.await.unwrap().lease().is_held());
    }

    #[sqlx::test]
    async fn frees_the_lock_soon_after_a_drop(pool: PgPool) {
        drop(acquired(&pool).await);

        let again = acquired(&pool).await;

        assert!(again.lease().is_held());
    }

    #[sqlx::test]
    async fn reads_lost_once_its_connection_drops(pool: PgPool) {
        let lock = acquired(&pool).await;
        let mut lease = lock.lease();

        let _other = take_over(&pool).await;

        until(&mut lease, false).await;
    }

    #[sqlx::test]
    async fn stays_lost_while_another_session_holds_the_lock(pool: PgPool) {
        let lock = acquired(&pool).await;
        let mut lease = lock.lease();
        let _other = take_over(&pool).await;
        until(&mut lease, false).await;

        tokio::time::sleep(BRISK.every * 10).await;

        assert!(!lease.is_held());
    }

    #[sqlx::test]
    async fn holds_the_lock_again_once_the_other_session_frees_it(pool: PgPool) {
        let lock = acquired(&pool).await;
        let mut lease = lock.lease();
        let mut other = take_over(&pool).await;
        until(&mut lease, false).await;

        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(KEY)
            .execute(&mut *other)
            .await
            .unwrap();

        until(&mut lease, true).await;
        assert!(waits_in_vain(&pool).await, "two instances hold the lock");
    }
}
