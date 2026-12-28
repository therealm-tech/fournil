//! Asks the forges again, beside the ticks, what the workspaces' connection credentials are. Before
//! each tick, seals them again to the current public key, and gives the repositories of one that no
//! longer serves to another connection of the workspace, with a `connection.replaced` event. A
//! `connection.expiring` one warns 14 then 3 days before one expires.

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use domain::config::AllowedHosts;
use domain::connection::{CheckFailure, ConnectionCheck, ConnectionKind, WARNINGS, warning_due};
use domain::event::{Cause, ConnectionExpiring, ConnectionReplaced, NewEvent, Source};
use domain::ports::event_log::EventLog;
use futures_util::future::join_all;
use store_postgres::connections::{CheckBefore, Due, Expiring, ForgeConnections, Switch};
use store_postgres::credentials::Keyring;
use tracing::{info, warn};

use crate::forges::{Refusals, allows};

/// How long a check holds before the forge is asked again.
pub const CHECK_EVERY: Duration = Duration::from_hours(1);
/// The same for a connection whose forge refused a call, though some refuse one about a repository
/// without refusing the credential, and for one that does not serve and that repositories wait for.
const AWAITED_EVERY: Duration = Duration::from_mins(5);
/// The most connections one pass asks about, all at once: the others wait for the next.
const CHECKS_PER_PASS: i64 = 20;
/// How long a check may take, GitLab's two requests included, before the pass goes on without
/// it and the connection waits its turn again.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

pub struct ConnectionWatch<C, L> {
    connections: ForgeConnections,
    /// `None` without `model_providers.private_key_file`: no credential opens, none is checked.
    keyring: Option<Keyring>,
    hosts: AllowedHosts,
    check: C,
    log: L,
    refusals: Refusals,
    timeout: Duration,
    /// The connections whose credential did not seal again, already reported.
    reported: Mutex<HashSet<uuid::Uuid>>,
}

impl<C: ConnectionCheck, L: EventLog> ConnectionWatch<C, L> {
    pub fn new(
        connections: ForgeConnections,
        keyring: Option<Keyring>,
        hosts: AllowedHosts,
        check: C,
        log: L,
        refusals: Refusals,
    ) -> Self {
        Self {
            connections,
            keyring,
            hosts,
            check,
            log,
            refusals,
            timeout: CHECK_TIMEOUT,
            reported: Mutex::default(),
        }
    }

    #[cfg(test)]
    fn with_timeout(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }

    #[cfg(test)]
    async fn pass(&self, now: jiff::Timestamp) {
        self.check(now).await;
        self.watch(now).await;
    }

    /// Asks the forges about the credentials whose turn it is, beside the ticks.
    pub async fn check(&self, now: jiff::Timestamp) {
        if let Some(keyring) = &self.keyring {
            self.check_due(keyring, now).await;
        }
    }

    /// Seals the credentials again to the current public key, replaces the connections that no
    /// longer serve, then gives the warnings due. It asks nothing of a forge.
    pub async fn watch(&self, now: jiff::Timestamp) {
        if let Some(keyring) = &self.keyring {
            self.reseal(keyring).await;
        }
        self.replace_unusable(now).await;
        self.warn(now).await;
    }

    async fn replace_unusable(&self, now: jiff::Timestamp) {
        let workspaces = match self.connections.to_switch(now).await {
            Ok(workspaces) => workspaces,
            Err(error) => {
                warn!(%error, "cannot read which repositories are to change connection");
                return;
            }
        };
        let mut switches = Vec::new();
        for workspace in workspaces {
            match self.connections.switch_unusable(workspace, now).await {
                Ok(done) => switches.extend(done),
                Err(error) => {
                    warn!(%workspace, %error, "cannot switch the repositories of a connection that no longer serves");
                }
            }
        }
        for switch in switches {
            info!(
                workspace = %switch.workspace_id,
                from = %switch.from,
                to = %switch.to,
                repositories = switch.repositories.len(),
                "switched to another forge connection"
            );
            let event = NewEvent::new(Source::Puller, now, &Cause::start(), replaced(switch));
            if let Err(error) = self.log.append(&event).await {
                warn!(%error, "cannot record that a forge connection was replaced");
            }
        }
    }

    /// Seals again to the current public key what a previous key sealed, so that a rotation
    /// ends without a restart. A failure waits for the next tick.
    async fn reseal(&self, keyring: &Keyring) {
        let done = match self.connections.reseal(keyring).await {
            Ok(done) => done,
            Err(error) => {
                warn!(%error, "cannot seal the forge credentials again");
                return;
            }
        };
        if done.resealed > 0 {
            info!(
                resealed = done.resealed,
                "forge credentials sealed again to the public key"
            );
        }
        let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        for unopened in done.unopened {
            if reported.insert(unopened.connection) {
                warn!(
                    workspace = %unopened.workspace,
                    connection = %unopened.connection,
                    error = %unopened.error,
                    "cannot seal a forge credential again to the public key"
                );
            }
        }
    }

    async fn check_due(&self, keyring: &Keyring, now: jiff::Timestamp) {
        let ago = |every| now - jiff::SignedDuration::try_from(every).unwrap_or_default();
        let before = CheckBefore {
            any: ago(CHECK_EVERY),
            awaited: ago(AWAITED_EVERY),
            refused: &self.refusals.take(),
        };
        let due = match self.connections.due(before, CHECKS_PER_PASS).await {
            Ok(due) => due,
            Err(error) => {
                warn!(%error, "cannot read the forge connections due for a check");
                return;
            }
        };
        join_all(
            due.iter()
                .map(|connection| self.check_one(keyring, connection, now)),
        )
        .await;
    }

    async fn check_one(&self, keyring: &Keyring, connection: &Due, now: jiff::Timestamp) {
        let answer = tokio::time::timeout(self.timeout, self.ask(keyring, connection))
            .await
            .unwrap_or_else(|_| {
                Err(CheckFailure::Unreachable(
                    "the forge did not answer in time".to_owned(),
                ))
            });
        let recorded = match answer {
            Ok(facts) => self.connections.record_facts(connection, &facts, now).await,
            Err(CheckFailure::Refused(reason)) => {
                info!(
                    workspace = %connection.workspace_id,
                    connection = %connection.id,
                    reason,
                    "a forge connection no longer serves"
                );
                self.connections
                    .record_refusal(connection, &reason, now)
                    .await
            }
            Err(CheckFailure::Unreachable(reason)) => {
                info!(connection = %connection.id, reason, "a forge did not answer a credential check");
                self.connections.record_attempt(connection, now).await
            }
        };
        if let Err(error) = recorded {
            warn!(connection = %connection.id, %error, "cannot record a credential check");
        }
    }

    async fn ask(
        &self,
        keyring: &Keyring,
        connection: &Due,
    ) -> Result<domain::connection::CredentialFacts, CheckFailure> {
        if connection.kind == ConnectionKind::GitlabToken && !allows(&self.hosts, &connection.url) {
            return Err(CheckFailure::Refused(
                "the operator no longer allows this GitLab instance".to_owned(),
            ));
        }
        let credential = connection.credential(keyring).map_err(|_| {
            CheckFailure::Refused(
                "the stored token does not open with the operator's keys: enter it again"
                    .to_owned(),
            )
        })?;
        self.check
            .check(
                connection.kind,
                &connection.url,
                connection.app,
                &credential,
            )
            .await
    }

    async fn warn(&self, now: jiff::Timestamp) {
        let (earliest, latest) = (WARNINGS[0], WARNINGS[WARNINGS.len() - 1]);
        let by = now + jiff::SignedDuration::from_hours(24 * i64::from(earliest));
        let expiring = match self.connections.expiring(by, latest).await {
            Ok(expiring) => expiring,
            Err(error) => {
                warn!(%error, "cannot read the forge connections about to expire");
                return;
            }
        };
        for connection in expiring {
            if let Some(days) = warning_due(connection.expires_at, now, connection.warned_days) {
                self.give(&connection, days, now).await;
            }
        }
    }

    async fn give(&self, connection: &Expiring, days: u8, now: jiff::Timestamp) {
        let event = NewEvent::new(
            Source::Puller,
            now,
            &Cause::start(),
            ConnectionExpiring {
                workspace_id: connection.workspace_id,
                workspace_slug: connection.workspace_slug.clone(),
                connection_id: connection.id,
                connection_name: connection.name.clone(),
                forge_url: connection.url.clone(),
                account: connection.account.clone(),
                expires_at: connection.expires_at,
                days,
            },
        );
        if let Err(error) = self.log.append(&event).await {
            warn!(connection = %connection.id, %error, "cannot record that a forge connection expires");
            return;
        }
        info!(
            workspace = %connection.workspace_id,
            connection = %connection.id,
            days,
            "warned that a forge connection expires"
        );
        if let Err(error) = self
            .connections
            .mark_warned(connection.id, connection.expires_at, days)
            .await
        {
            warn!(connection = %connection.id, %error, "cannot record the warning given");
        }
    }
}

fn replaced(switch: Switch) -> ConnectionReplaced {
    ConnectionReplaced {
        workspace_id: switch.workspace_id,
        workspace_slug: switch.workspace_slug,
        connection_id: switch.from,
        connection_name: switch.from_name,
        substitute_id: switch.to,
        substitute_name: switch.to_name,
        forge_url: switch.url,
        repositories: switch.repositories,
    }
}
