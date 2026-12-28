//! Sends what a person must act on to the webhooks of the workspace it concerns, and of no other.

#[cfg(test)]
mod tests;

use domain::config::AllowedHosts;
use domain::event::{About, Event, EventKind, Payload};
use domain::ports::notifier::Notifier;
use domain::ports::{PortError, PortResult};
use futures_util::future::join_all;
use notifier_webhook::{Chat, Message, chat_url, failure};
use store_postgres::Database;
use store_postgres::accounts::StoreError;
use store_postgres::credentials::Keyring;
use store_postgres::webhooks::Target;
use tracing::{debug, info, warn};
use uuid::Uuid;

pub struct WorkspaceNotifier<C> {
    database: Database,
    /// `None` without `model_providers.private_key_file`: no URL opens, nothing is posted.
    keyring: Option<Keyring>,
    hosts: AllowedHosts,
    chat: C,
}

impl<C: Chat> WorkspaceNotifier<C> {
    pub fn new(database: Database, keyring: Option<Keyring>, hosts: AllowedHosts, chat: C) -> Self {
        Self {
            database,
            keyring,
            hosts,
            chat,
        }
    }

    /// The workspace `event` concerns: the one it names, or the one that managed the ticket's
    /// repository then.
    async fn workspace(&self, event: &Event, kind: &EventKind) -> PortResult<Option<Uuid>> {
        match kind.about() {
            About::Day { workspace, .. } | About::Connection { workspace, .. } => {
                Ok(Some(workspace))
            }
            About::Ticket(ticket) => self
                .database
                .repositories()
                .manager_at(&ticket.id().repo, event.time)
                .await
                .map_err(port),
        }
    }

    async fn post(&self, target: &Target, message: &Message) -> Result<(), String> {
        let url = self
            .keyring
            .as_ref()
            .and_then(|keyring| target.url(keyring).ok())
            .ok_or("the stored URL does not open with the operator's keys: enter it again")?;
        let url =
            chat_url(target.kind, url.expose(), &self.hosts).map_err(|error| error.to_string())?;
        self.chat
            .post(target.kind, &url, message)
            .await
            .map_err(|error| failure(&error).to_owned())
    }

    async fn deliver(&self, event: &Event, target: &Target, message: &Message) {
        let failure = self.post(target, message).await.err();
        if let Some(reason) = &failure {
            info!(
                event_id = %event.id,
                workspace = %target.workspace_id,
                webhook = %target.id,
                reason,
                "a webhook did not take a notification, not retried"
            );
        }
        let recorded = self
            .database
            .webhooks()
            .record(target, failure.as_deref())
            .await;
        if let Err(error) = recorded {
            warn!(webhook = %target.id, %error, "cannot record what became of a notification");
        }
    }
}

impl<C: Chat> Notifier for WorkspaceNotifier<C> {
    /// Posts to every webhook of the workspace at once, each failure shown to its admins alone.
    async fn notify(&self, event: &Event) -> PortResult<()> {
        let Payload::Known(kind) = &event.payload else {
            debug!(event_id = %event.id, event_type = event.type_name(), "skipping an event of a type this notifier does not know");
            return Ok(());
        };
        let Some(message) = Message::of(kind) else {
            return Ok(());
        };
        let Some(workspace) = self.workspace(event, kind).await? else {
            info!(event_id = %event.id, subject = event.subject, "no workspace manages what this event is about, notifying nobody");
            return Ok(());
        };
        let targets = self
            .database
            .webhooks()
            .targets(workspace)
            .await
            .map_err(port)?;
        debug!(event_id = %event.id, %workspace, webhooks = targets.len(), "notifying");
        join_all(
            targets
                .iter()
                .map(|target| self.deliver(event, target, &message)),
        )
        .await;
        Ok(())
    }
}

fn port(error: StoreError) -> PortError {
    PortError::Transient(error.into())
}
