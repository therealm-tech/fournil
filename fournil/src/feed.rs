//! What the scheduler has to act on: the puller's snapshots, read from the database.

#[cfg(test)]
mod tests;

use std::time::Duration;

use domain::observation::Snapshot;
use jiff::Timestamp;
use store_postgres::Lease;
use store_postgres::accounts::StoreResult;
use store_postgres::snapshots::Snapshots;
use store_postgres::wakeups::Wakeups;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::standalone::reconcile;

/// How long after a tick a pass may start and still count: a forge's list of issues may lag
/// behind a label just written.
const SETTLE: Duration = Duration::from_secs(2);

/// Gives the scheduler each pass once, and only one that started after its last tick on a pass
/// ended: an earlier one may show a ticket as it was before that tick moved it, and the scheduler
/// would move it again.
pub struct Feed {
    snapshots: Snapshots,
    lease: Lease,
    settle: Duration,
    /// Only a pass that started after this counts, on the database's clock; `None` until it is
    /// known.
    after: Option<Timestamp>,
    /// Whether the last [`Feed::next`] gave a pass.
    gave: bool,
}

impl Feed {
    /// A scheduler that starts takes no pass from before it did, on which another one may have
    /// acted; nor does one whose `lease` was lost in between.
    pub async fn start(snapshots: Snapshots, lease: Lease) -> Self {
        let mut feed = Self {
            snapshots,
            lease,
            settle: SETTLE,
            after: None,
            gave: false,
        };
        feed.wait_for_a_pass_after(Duration::ZERO).await;
        feed
    }

    /// The input of each tick to run now, oldest first: an empty one when no pass is new, since
    /// a tick also closes the leases of the runs that ended and stops those of a spent day.
    ///
    /// # Errors
    ///
    /// The database's: no tick runs then.
    pub async fn next(&mut self) -> StoreResult<Vec<Snapshot>> {
        self.gave = false;
        if self.lease.was_lost() {
            self.after = None;
        }
        let after = match self.after {
            Some(after) => after,
            None => *self.after.insert(self.snapshots.now().await?),
        };
        let fresh = self.snapshots.after(after).await?;
        debug!(passes = fresh.len(), %after, "read what the puller kept");
        if !fresh.is_empty() {
            self.gave = true;
            return Ok(fresh);
        }
        let now = self.snapshots.now().await?;
        // Moved back alone, for a clock set back: moved forward, it would leave out the pass
        // under way, and each one after it.
        self.after = Some(after.min(now.saturating_add(self.settle).unwrap_or(now)));
        Ok(vec![Snapshot::empty(now)])
    }

    /// Records that the ticks of the last [`Feed::next`] ended. One on no pass wrote to no
    /// forge.
    pub async fn acted(&mut self) {
        if self.gave {
            self.wait_for_a_pass_after(self.settle).await;
        }
    }

    async fn wait_for_a_pass_after(&mut self, delay: Duration) {
        self.after = match self.snapshots.now().await {
            Ok(now) => Some(now.saturating_add(delay).unwrap_or(now)),
            Err(error) => {
                warn!(%error, "cannot read the database's clock, the next tick waits for a pass that starts after it");
                None
            }
        };
    }
}

/// Runs `prepare` then a `tick` on what `feed` gives: at once, each time the puller keeps a pass,
/// and after `interval` without one.
pub async fn schedule(
    feed: &mut Feed,
    wakeups: &mut Wakeups,
    interval: Duration,
    shutdown: &CancellationToken,
    mut lease: Lease,
    mut prepare: impl AsyncFnMut(),
    mut tick: impl AsyncFnMut(&Snapshot),
) {
    reconcile(
        shutdown,
        &mut lease,
        async || {
            prepare().await;
            let snapshots = match feed.next().await {
                Ok(snapshots) => snapshots,
                Err(error) => {
                    warn!(%error, "cannot read what the puller kept, skipping this tick");
                    return;
                }
            };
            for snapshot in &snapshots {
                tick(snapshot).await;
            }
            feed.acted().await;
        },
        async || {
            let woken = async { while !wakeups.wait().await {} };
            if tokio::time::timeout(interval, woken).await.is_err() {
                debug!("no pass of the puller woke the scheduler");
            }
        },
    )
    .await;
}
