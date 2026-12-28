//! Lists what each workspace's forge connections reach, which the web UI offers to attach: it
//! cannot open a credential itself.

#[cfg(test)]
mod tests;

use std::time::Duration;

use domain::config::AllowedHosts;
use domain::connection::{CheckFailure, ConnectionCheck, ConnectionKind, ReachableRepository};
use futures_util::future::join_all;
use store_postgres::Database;
use store_postgres::connections::Due;
use store_postgres::credentials::Keyring;
use tracing::{debug, info, warn};

use crate::forges::allows;

/// How often fournil looks for a connection to list: a new one waits no longer.
pub const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How long a list holds before the forge is asked again.
const LIST_EVERY: Duration = Duration::from_mins(10);
/// The same for a list that failed or is empty, as a GitHub App's is until it is installed.
const RETRY_EVERY: Duration = Duration::from_mins(1);
/// The most connections listed at once: the others wait for their turn.
const LISTS_AT_ONCE: i64 = 5;
const LIST_TIMEOUT: Duration = Duration::from_mins(1);

pub struct Listing<C> {
    database: Database,
    /// `None` without `[model_providers] private_key_file`: no credential opens.
    keyring: Option<Keyring>,
    hosts: AllowedHosts,
    check: C,
}

impl<C: ConnectionCheck> Listing<C> {
    pub fn new(
        database: Database,
        keyring: Option<Keyring>,
        hosts: AllowedHosts,
        check: C,
    ) -> Self {
        Self {
            database,
            keyring,
            hosts,
            check,
        }
    }

    /// Lists again what the connections whose turn it is reach, at the time on the clock that
    /// dates the attachments.
    pub async fn pass(&self) {
        match self.database.repositories().now().await {
            Ok(now) => self.list(now).await,
            Err(error) => warn!(%error, "cannot date a list of repositories, trying again"),
        }
    }

    async fn list(&self, now: jiff::Timestamp) {
        let Some(keyring) = &self.keyring else {
            return;
        };
        let due = match self
            .database
            .connections()
            .list_due(now, LISTS_AT_ONCE)
            .await
        {
            Ok(due) => due,
            Err(error) => {
                warn!(%error, "cannot read the forge connections due for a list");
                return;
            }
        };
        join_all(due.iter().map(|due| self.list_one(keyring, due, now))).await;
    }

    async fn list_one(&self, keyring: &Keyring, due: &Due, now: jiff::Timestamp) {
        let answer = tokio::time::timeout(LIST_TIMEOUT, self.ask(keyring, due))
            .await
            .unwrap_or_else(|_| {
                Err(CheckFailure::Unreachable(
                    "the forge did not answer in time".to_owned(),
                ))
            });
        let recorded = match answer {
            Ok(listed) => {
                debug!(connection = %due.id, repositories = listed.len(), "listed");
                let every = if listed.is_empty() {
                    RETRY_EVERY
                } else {
                    LIST_EVERY
                };
                let repositories = self.database.repositories();
                repositories
                    .record_listing(due, &listed, now, after(now, every))
                    .await
            }
            Err(failure) => {
                let refused = matches!(failure, CheckFailure::Refused(_));
                let (CheckFailure::Refused(reason) | CheckFailure::Unreachable(reason)) = failure;
                info!(connection = %due.id, reason, "cannot list what a forge connection reaches");
                let connections = self.database.connections();
                connections
                    .postpone_listing(due, after(now, RETRY_EVERY), refused)
                    .await
            }
        };
        if let Err(error) = recorded {
            warn!(connection = %due.id, %error, "cannot record what a forge connection reaches");
        }
    }

    async fn ask(
        &self,
        keyring: &Keyring,
        due: &Due,
    ) -> Result<Vec<ReachableRepository>, CheckFailure> {
        if due.kind == ConnectionKind::GitlabToken && !allows(&self.hosts, &due.url) {
            return Err(CheckFailure::Refused(
                "the operator does not allow this GitLab instance".to_owned(),
            ));
        }
        let credential = due
            .credential(keyring)
            .map_err(|error| CheckFailure::Refused(error.to_string()))?;
        self.check
            .repositories(due.kind, &due.url, due.app, &credential)
            .await
    }
}

fn after(now: jiff::Timestamp, delay: Duration) -> jiff::Timestamp {
    now + jiff::SignedDuration::try_from(delay).unwrap_or_default()
}
