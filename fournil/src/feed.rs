//! What the scheduler has to act on: the puller's snapshots, read from the database.

#[cfg(test)]
mod tests;

use domain::observation::Snapshot;
use jiff::Timestamp;
use store_postgres::accounts::StoreResult;
use store_postgres::snapshots::Snapshots;
use tracing::{debug, warn};

/// Gives the scheduler each pass once, and only one that started after its last tick ended: an
/// earlier one may show a ticket as it was before that tick moved it, and the scheduler would
/// move it again.
pub struct Feed {
    snapshots: Snapshots,
    /// When the last tick ended, on the database's clock; `None` until it is known.
    acted: Option<Timestamp>,
}

impl Feed {
    /// A scheduler that starts takes no pass from before it did: another one may have acted on
    /// it.
    pub fn new(snapshots: Snapshots) -> Self {
        Self {
            snapshots,
            acted: None,
        }
    }

    /// The input of each tick to run now, oldest first: an empty one when no pass is new, since
    /// a tick also closes the leases of the runs that ended and stops those of a spent day.
    ///
    /// # Errors
    ///
    /// The database's: no tick runs then.
    pub async fn next(&mut self) -> StoreResult<Vec<Snapshot>> {
        let after = match self.acted {
            Some(acted) => acted,
            None => *self.acted.insert(self.snapshots.now().await?),
        };
        let mut fresh = self.snapshots.after(after).await?;
        debug!(passes = fresh.len(), %after, "read what the puller kept");
        if fresh.is_empty() {
            fresh.push(Snapshot::empty(self.snapshots.now().await?));
        }
        Ok(fresh)
    }

    /// Records that the ticks of the last [`Feed::next`] ended.
    pub async fn acted(&mut self) {
        self.acted = match self.snapshots.now().await {
            Ok(now) => Some(now),
            Err(error) => {
                warn!(%error, "cannot date the end of the tick, the next one takes only a pass that starts after it");
                None
            }
        };
    }
}
