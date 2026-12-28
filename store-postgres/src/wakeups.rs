//! Wakes a reader of a table when another process writes to it, through `LISTEN/NOTIFY`.

use std::time::Duration;

use domain::ports::BoxError;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::time::Instant;

/// How long a reader waits before it looks at the table again without a notification, which a
/// lost connection swallows.
pub(crate) const POLL: Duration = Duration::from_secs(5);

/// Tells a reader when to look at its table again.
#[derive(Debug)]
pub struct Wakeups {
    pool: PgPool,
    channel: &'static str,
    /// `None` once its connection is lost, until the next wait opens another.
    listener: Option<PgListener>,
    /// When to open it again: kept here, as a caller may give up a wait before it comes.
    retry_at: Instant,
}

impl Wakeups {
    pub(crate) async fn listen(pool: &PgPool, channel: &'static str) -> Result<Self, sqlx::Error> {
        Ok(Self {
            listener: Some(listen(pool, channel).await?),
            pool: pool.clone(),
            channel,
            retry_at: Instant::now(),
        })
    }

    /// Completes when the table may have changed since the last call, and after five seconds at
    /// most, ten while its connection is lost: a wake-up is a reason to read the table, not a
    /// promise of a change. `false` when nothing but the time woke it.
    pub async fn wait(&mut self) -> bool {
        let channel = self.channel;
        let Some(listener) = &mut self.listener else {
            tokio::time::sleep_until(self.retry_at).await;
            let listening = tokio::time::timeout(POLL, listen(&self.pool, channel)).await;
            match listening
                .map_err(BoxError::from)
                .and_then(|l| l.map_err(BoxError::from))
            {
                Ok(listener) => {
                    tracing::info!(channel, "listening to the database again");
                    self.listener = Some(listener);
                }
                Err(error) => {
                    tracing::warn!(channel, %error, "cannot listen to the database, looking at it every {POLL:?}");
                    self.retry_at = Instant::now() + POLL;
                }
            }
            return self.listener.is_some();
        };
        match tokio::time::timeout(POLL, listener.try_recv()).await {
            Err(_) => return false,
            Ok(Ok(Some(_))) => while listener.next_buffered().is_some() {},
            Ok(Ok(None)) => {
                tracing::warn!(channel, "lost the connection that listens to the database");
                self.lost();
            }
            Ok(Err(error)) => {
                tracing::warn!(channel, %error, "lost the connection that listens to the database");
                self.lost();
            }
        }
        true
    }

    fn lost(&mut self) {
        self.listener = None;
        self.retry_at = Instant::now() + POLL;
    }
}

#[cfg(test)]
mod tests;

async fn listen(pool: &PgPool, channel: &str) -> Result<PgListener, sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    // Reconnecting is `Wakeups::wait`'s, which has the table read again afterwards.
    listener.eager_reconnect(false);
    listener.listen(channel).await?;
    Ok(listener)
}
