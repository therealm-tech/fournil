//! What the scheduler has to act on: the pullers' snapshots, read from the database.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::Duration;

use domain::event::Cause;
use domain::observation::Snapshot;
use domain::repo::RepoRef;
use jiff::Timestamp;
use store_postgres::Lease;
use store_postgres::accounts::StoreResult;
use store_postgres::snapshots::Snapshots;
use store_postgres::wakeups::Wakeups;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::ticking::reconcile;

/// How long after a tick a pass may start and still count: a forge's list of issues may lag
/// behind a label just written.
pub const SETTLE: Duration = Duration::from_secs(2);

/// Gives the scheduler each pass once, and of a repository only one that started after its last
/// tick on it ended: an earlier one may show a ticket as it was before that tick moved it, and the
/// scheduler would move it again. Each repository counts by itself, since several pullers read
/// them, each at its own pace.
pub struct Feed {
    snapshots: Snapshots,
    lease: Lease,
    settle: Duration,
    /// Only a pass that started after this counts, on the database's clock, for a repository no
    /// tick acted on since; `None` until it is known.
    start: Option<Timestamp>,
    /// The same for the others, moved by each tick.
    seen: BTreeMap<RepoRef, Timestamp>,
    /// The repositories [`Feed::next`] gave last, until the ticks on them ended.
    given: Vec<RepoRef>,
    /// The last pass given of each repository. A clock set back would make it look new.
    last: BTreeMap<RepoRef, Cause>,
}

impl Feed {
    /// A scheduler that starts takes no pass from before it did, on which another one may have
    /// acted; nor does one whose `lease` was lost in between.
    pub async fn start(snapshots: Snapshots, lease: Lease) -> Self {
        let mut feed = Self {
            snapshots,
            lease,
            settle: SETTLE,
            start: None,
            seen: BTreeMap::new(),
            given: Vec::new(),
            last: BTreeMap::new(),
        };
        feed.start = feed.after(Duration::ZERO).await;
        feed
    }

    /// The input of each tick to run now, oldest first: an empty one when no pass is new, since
    /// a tick also closes the leases of the runs that ended and stops those of a spent day.
    ///
    /// # Errors
    ///
    /// The database's: no tick runs then.
    pub async fn next(&mut self) -> StoreResult<Vec<Snapshot>> {
        self.given.clear();
        if self.lease.was_lost() {
            self.start = None;
        }
        let start = if let Some(start) = self.start {
            start
        } else {
            let now = self.snapshots.now().await?;
            // Every repository waits for a pass that starts from now on.
            self.seen.clear();
            *self.start.insert(later(now, self.settle))
        };
        let mut fresh = self.snapshots.after(start, &self.seen).await?;
        for pass in &mut fresh {
            let new = |repo: &RepoRef| self.last.get(repo) != Some(&pass.cause);
            pass.repositories.retain(|observed| new(&observed.repo));
            pass.unreachable.retain(new);
        }
        fresh.retain(|pass| !pass.repositories.is_empty() || !pass.unreachable.is_empty());
        debug!(passes = fresh.len(), %start, "read what the pullers kept");
        if fresh.is_empty() {
            // Moved back alone, for a clock set back: moved forward, they would leave out the
            // passes under way, and each one after them.
            let now = self.snapshots.now().await?;
            let latest = later(now, self.settle);
            self.start = Some(start.min(latest));
            for after in self.seen.values_mut() {
                *after = latest.min(*after);
            }
            return Ok(vec![Snapshot::empty(now)]);
        }
        for pass in &fresh {
            let read = pass.repositories.iter().map(|observed| &observed.repo);
            for repo in read.chain(&pass.unreachable) {
                self.given.push(repo.clone());
                self.last.insert(repo.clone(), pass.cause.clone());
            }
        }
        Ok(fresh)
    }

    /// Records that the ticks of the last [`Feed::next`] ended. One on no pass wrote to no
    /// forge.
    pub async fn acted(&mut self) {
        if self.given.is_empty() {
            return;
        }
        match self.after(self.settle).await {
            Some(after) => {
                let given = self.given.drain(..).map(|repo| (repo, after));
                self.seen.extend(given);
            }
            None => self.start = None,
        }
    }

    /// The date a pass must start after, `delay` from now.
    async fn after(&self, delay: Duration) -> Option<Timestamp> {
        match self.snapshots.now().await {
            Ok(now) => Some(later(now, delay)),
            Err(error) => {
                warn!(%error, "cannot read the database's clock, the next tick waits for a pass that starts after it");
                None
            }
        }
    }
}

fn later(at: Timestamp, delay: Duration) -> Timestamp {
    at.saturating_add(delay).unwrap_or(at)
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
        async || lease.held().await,
        async || {
            prepare().await;
            let snapshots = match feed.next().await {
                Ok(snapshots) => snapshots,
                Err(error) => {
                    warn!(%error, "cannot read what the pullers kept, skipping this tick");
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
