//! Sends what a person must act on to the webhooks of the workspace it concerns, and of no other.
//! Each workspace has a queue of its own, so that slow webhooks hold back its messages alone.

#[cfg(test)]
mod tests;

use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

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
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Past this, a workspace whose webhooks are too slow loses its messages.
const QUEUE: usize = 50;
/// What a stop leaves the messages still queued: as long as one post.
const GRACE: Duration = Duration::from_secs(10);

struct Job {
    event: Event,
    message: Message,
}

pub struct WorkspaceNotifier<C> {
    posting: Arc<Posting<C>>,
    /// What waits behind the message being posted; a workspace is there while its task runs.
    queues: Arc<Mutex<HashMap<Uuid, VecDeque<Job>>>>,
    tasks: TaskTracker,
}

impl<C> Clone for WorkspaceNotifier<C> {
    fn clone(&self) -> Self {
        Self {
            posting: Arc::clone(&self.posting),
            queues: Arc::clone(&self.queues),
            tasks: self.tasks.clone(),
        }
    }
}

struct Posting<C> {
    database: Database,
    /// `None` without `model_providers.private_key_file`: no URL opens, nothing is posted.
    keyring: Option<Keyring>,
    hosts: AllowedHosts,
    chat: C,
}

impl<C: Chat + 'static> WorkspaceNotifier<C> {
    pub fn new(database: Database, keyring: Option<Keyring>, hosts: AllowedHosts, chat: C) -> Self {
        Self {
            posting: Arc::new(Posting {
                database,
                keyring,
                hosts,
                chat,
            }),
            queues: Arc::default(),
            tasks: TaskTracker::new(),
        }
    }

    /// Waits for what is queued, no longer than [`GRACE`]: the rest is lost, as a failed post is.
    pub async fn finish(&self) {
        self.tasks.close();
        if tokio::time::timeout(GRACE, self.tasks.wait())
            .await
            .is_err()
        {
            warn!("stopping before every notification is posted");
        }
    }

    fn queues(&self) -> MutexGuard<'_, HashMap<Uuid, VecDeque<Job>>> {
        self.queues.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn queue(&self, workspace: Uuid, job: Job) {
        match self.queues().entry(workspace) {
            Entry::Occupied(queue) if queue.get().len() >= QUEUE => {
                warn!(event_id = %job.event.id, %workspace, "the workspace's webhooks are too slow, dropping a notification");
            }
            Entry::Occupied(mut queue) => queue.get_mut().push_back(job),
            Entry::Vacant(idle) => {
                idle.insert(VecDeque::new());
                self.tasks.spawn(self.clone().work(workspace, job));
            }
        }
    }

    /// Posts `job` then what was queued behind it, in order.
    async fn work(self, workspace: Uuid, job: Job) {
        let mut next = Some(job);
        while let Some(job) = next {
            self.posting.tell(workspace, &job).await;
            next = self.next(workspace);
        }
    }

    fn next(&self, workspace: Uuid) -> Option<Job> {
        let mut queues = self.queues();
        let job = queues.get_mut(&workspace).and_then(VecDeque::pop_front);
        if job.is_none() {
            queues.remove(&workspace);
        }
        job
    }
}

impl<C: Chat> Posting<C> {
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

    /// Posts to every webhook of the workspace at once, each failure shown to its admins alone.
    async fn tell(&self, workspace: Uuid, Job { event, message }: &Job) {
        let targets = match self.database.webhooks().targets(workspace).await {
            Ok(targets) => targets,
            Err(error) => {
                warn!(event_id = %event.id, %workspace, %error, "cannot read the webhooks to notify");
                return;
            }
        };
        debug!(event_id = %event.id, %workspace, webhooks = targets.len(), "notifying");
        join_all(
            targets
                .iter()
                .map(|target| self.deliver(event, target, message)),
        )
        .await;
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

impl<C: Chat + 'static> Notifier for WorkspaceNotifier<C> {
    /// Queues the message for the workspace's webhooks, without waiting for any of them.
    async fn notify(&self, event: &Event) -> PortResult<()> {
        let Payload::Known(kind) = &event.payload else {
            debug!(event_id = %event.id, event_type = event.type_name(), "skipping an event of a type this notifier does not know");
            return Ok(());
        };
        let Some(message) = Message::of(kind) else {
            return Ok(());
        };
        let Some(workspace) = self.posting.workspace(event, kind).await? else {
            info!(event_id = %event.id, subject = event.subject, "no workspace manages what this event is about, notifying nobody");
            return Ok(());
        };
        let event = event.clone();
        self.queue(workspace, Job { event, message });
        Ok(())
    }
}

fn port(error: StoreError) -> PortError {
    PortError::Transient(error.into())
}
