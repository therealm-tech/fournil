//! The puller's own loop: it takes its share of the workspaces, reads their repositories on the
//! forges, and keeps what they said in the database.

#[cfg(test)]
mod tests;

use std::time::Duration;

use domain::config::{Component, OperatorConfig};
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, Tickets};
use puller::{Holdings, Puller};
use store_postgres::accounts::StoreError;
use store_postgres::credentials::KeyError;
use store_postgres::pullers::{BEAT, Share};
use store_postgres::wakeups::Wakeups;
use store_postgres::{Database, DatabaseError};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::forges::{Forges, Refusals, keyring};
use crate::ports;
use crate::ticking::reconcile;

/// The shortest time between two passes, when the publisher's reports call for one early.
const EARLIEST: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum PullingError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    CredentialKey(#[from] KeyError),
    #[error("cannot listen to the publisher's reports")]
    Reports(#[source] StoreError),
}

/// `fournil puller`: the puller alone, until `shutdown`.
///
/// # Errors
///
/// A database it cannot reach, or a private key it cannot read.
pub async fn puller(
    config: &OperatorConfig,
    shutdown: CancellationToken,
) -> Result<(), PullingError> {
    let keyring = keyring(&config.model_providers)?;
    let database = Database::connect(&config.database, Component::Puller).await?;
    let forges = Forges::new(
        database.clone(),
        keyring,
        config.allowed_hosts.clone(),
        Refusals::default(),
    );
    serve(&database, forges.clone(), forges, config, &shutdown).await
}

/// Reads its share of `holdings` on `forges` until `shutdown`, then leaves it to the other pullers
/// of `database`.
///
/// # Errors
///
/// Reports of the publisher it cannot listen to.
pub async fn serve(
    database: &Database,
    forges: impl Tickets + ChangeRequests,
    holdings: impl Holdings,
    config: &OperatorConfig,
    shutdown: &CancellationToken,
) -> Result<(), PullingError> {
    let mut reports = database
        .commands()
        .reported()
        .await
        .map_err(PullingError::Reports)?;
    let share = database.share();
    let observations = ports::Observations {
        records: database.observations(),
        snapshots: database.snapshots(),
        share: share.clone(),
    };
    let mut puller = Puller::new(forges, database.event_log(), observations, holdings);
    let interval = config.timing.poll_interval;
    info!(poll_interval = ?interval, "pulling");
    tokio::select! {
        () = pull(&mut puller, interval, &mut reports, shutdown) => {}
        () = show_alive(&share) => {}
    }
    if let Err(error) = share.leave().await {
        warn!(%error, "cannot leave the workspaces to the other pullers, which wait to take them");
    }
    Ok(())
}

/// Keeps the puller's share for as long as it runs, however long a pass takes.
async fn show_alive(share: &Share) {
    loop {
        tokio::time::sleep(BEAT).await;
        if let Err(error) = share.renew().await {
            warn!(%error, "cannot show the other pullers that this one is alive");
        }
    }
}

/// Reads the forges at once, then `interval` after each pass, or as soon as a ticket waits for it
/// to go on from what the publisher did, until `shutdown` is cancelled.
async fn pull<F: Tickets + ChangeRequests, L: EventLog, H: Holdings>(
    puller: &mut Puller<F, L, ports::Observations, H>,
    interval: Duration,
    reports: &mut Wakeups,
    shutdown: &CancellationToken,
) {
    reconcile(
        shutdown,
        async || {},
        async || {
            let Some(pass) = puller.pass().await else {
                return;
            };
            tokio::select! {
                biased;
                () = shutdown.cancelled() => {}
                () = puller.keep(&pass) => {}
            }
        },
        async || {
            let earliest = interval.min(EARLIEST);
            tokio::time::sleep(earliest).await;
            let reported = async { while !reports.wait().await {} };
            if tokio::time::timeout(interval.saturating_sub(earliest), reported)
                .await
                .is_ok()
            {
                tracing::debug!("the publisher reported, reading the forges early");
            }
        },
    )
    .await;
}
