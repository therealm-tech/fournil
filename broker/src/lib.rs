//! The broker through which the author runs of a project share facts while their tickets
//! advance in parallel. Each run reaches it as an MCP server over HTTP on the loopback, with a
//! token of its own; every message, and every delivery, is an event of the log.

mod book;
mod server;

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use domain::event::{
    Cause, Event, EventId, MessagePosted, MessageRead, NewEvent, Source, role_name,
};
use domain::outcome::Role;
use domain::ports::broker::{Broker, BrokerAccess, BrokerMessage, Grant};
use domain::ports::event_log::EventLog;
use domain::ports::{PortError, PortResult};
use domain::run::RunId;
use domain::secret::Secret;
use rand::Rng as _;
use subtle::ConstantTimeEq as _;

use crate::book::Book;
pub use crate::book::WINDOW;
pub use crate::server::{bind, bind_loopback, serve};

/// The longest message, in bytes: a fact, not a document.
pub const MAX_MESSAGE_BYTES: usize = 2048;
/// How many messages one run may post.
pub const MAX_MESSAGES_PER_RUN: usize = 10;

/// Why the broker refuses a message, worded for the agent.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Refusal {
    #[error("the message is empty")]
    Empty,
    #[error(
        "the message is {0} bytes long, over the {MAX_MESSAGE_BYTES} allowed: state the fact alone"
    )]
    TooLong(usize),
    #[error("this run already posted {MAX_MESSAGES_PER_RUN} messages, the most it may")]
    TooMany,
    #[error("the broker cannot record the message: {0}")]
    Log(#[from] PortError),
}

struct Admitted {
    token: Secret,
    grant: Grant,
}

struct Inner<L> {
    log: L,
    url: String,
    book: tokio::sync::Mutex<Book>,
    admitted: Mutex<Vec<Admitted>>,
}

/// The broker of every project. It records into `L` and learns from what it records, so the
/// components that let tickets go must append through it: see [`EventLog`] below.
pub struct MessageBroker<L> {
    inner: Arc<Inner<L>>,
}

impl<L> Clone for MessageBroker<L> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<L: EventLog> MessageBroker<L> {
    /// A broker reached at `url`, knowing what `history`, the event log read back, holds.
    pub fn new(log: L, url: impl Into<String>, history: impl IntoIterator<Item = Event>) -> Self {
        let mut book = Book::default();
        for event in history {
            book.apply(&event);
        }
        Self {
            inner: Arc::new(Inner {
                log,
                url: url.into(),
                book: tokio::sync::Mutex::new(book),
                admitted: Mutex::default(),
            }),
        }
    }

    /// Where the runs reach the broker.
    pub(crate) fn url(&self) -> &str {
        &self.inner.url
    }

    fn lock_admitted(&self) -> std::sync::MutexGuard<'_, Vec<Admitted>> {
        self.inner
            .admitted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The grant of the run holding `token`, compared in constant time.
    pub(crate) fn admitted(&self, token: &str) -> Option<Grant> {
        self.lock_admitted()
            .iter()
            .find(|a| bool::from(a.token.expose().as_bytes().ct_eq(token.as_bytes())))
            .map(|a| a.grant.clone())
    }

    async fn record(&self, book: &mut Book, event: NewEvent) -> PortResult<EventId> {
        let id = self.inner.log.append(&event).await?;
        book.apply(&event.stored(id));
        Ok(id)
    }

    pub(crate) async fn post(&self, grant: &Grant, text: &str) -> Result<EventId, Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refusal::Empty);
        }
        if text.len() > MAX_MESSAGE_BYTES {
            return Err(Refusal::TooLong(text.len()));
        }
        let mut book = self.inner.book.lock().await;
        if book.posted_by(&grant.run.0) >= MAX_MESSAGES_PER_RUN {
            return Err(Refusal::TooMany);
        }
        let posted = MessagePosted {
            ticket: (&grant.ticket).into(),
            workspace_id: Some(grant.workspace),
            project: grant.project.clone(),
            run_id: grant.run.0.clone(),
            role: role_name(grant.role).to_owned(),
            milestone: grant.milestone.clone(),
            text: text.to_owned(),
        };
        let event = NewEvent::new(
            Source::Broker,
            jiff::Timestamp::now(),
            &Cause::start(),
            posted,
        );
        let id = self.record(&mut book, event).await?;
        tracing::debug!(event_id = %id, run = %grant.run, ticket = %grant.ticket, "message posted");
        Ok(id)
    }

    /// Hands the run the messages its ticket has not read, and records that it read them.
    pub(crate) async fn deliver(&self, grant: &Grant) -> PortResult<Vec<BrokerMessage>> {
        let mut book = self.inner.book.lock().await;
        let unread = book.unread(grant.workspace, &grant.project, &grant.ticket);
        if unread.is_empty() {
            return Ok(unread);
        }
        let read = MessageRead {
            ticket: (&grant.ticket).into(),
            project: grant.project.clone(),
            run_id: grant.run.0.clone(),
            role: role_name(grant.role).to_owned(),
            message_ids: unread.iter().map(|m| m.id).collect(),
        };
        let event = NewEvent::new(
            Source::Broker,
            jiff::Timestamp::now(),
            &Cause::start(),
            read,
        );
        let id = self.record(&mut book, event).await?;
        tracing::debug!(event_id = %id, run = %grant.run, ticket = %grant.ticket, messages = unread.len(), "messages delivered");
        Ok(unread)
    }
}

/// A token of 256 bits from the operating system's generator, in hex.
fn new_token() -> Secret {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    Secret::new(bytes.iter().fold(String::with_capacity(64), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    }))
}

impl<L: EventLog + 'static> Broker for MessageBroker<L> {
    async fn open(&self, grant: Grant) -> PortResult<BrokerAccess> {
        if grant.role == Role::Reviewer {
            return Err(PortError::Denied(
                "the reviewer loads nothing but its base branch".to_owned(),
            ));
        }
        let unread = self.deliver(&grant).await?;
        let token = new_token();
        let run = grant.run.clone();
        {
            let mut admitted = self.lock_admitted();
            admitted.retain(|a| a.grant.run != run);
            admitted.push(Admitted {
                token: token.clone(),
                grant,
            });
        }
        tracing::info!(%run, unread = unread.len(), "run admitted to the broker");
        Ok(BrokerAccess {
            url: self.inner.url.clone(),
            token,
            unread,
        })
    }

    fn close(&self, run: &RunId) {
        self.lock_admitted().retain(|a| a.grant.run != *run);
        tracing::debug!(%run, "run's broker token revoked");
    }
}

/// Every event goes on to the log; the broker keeps what it needs of it, such as a ticket let
/// go, whose messages no other ticket receives from then on.
impl<L: EventLog> EventLog for MessageBroker<L> {
    async fn append(&self, event: &NewEvent) -> PortResult<EventId> {
        let id = self.inner.log.append(event).await?;
        self.inner.book.lock().await.apply(&event.stored(id));
        Ok(id)
    }
}

#[cfg(test)]
mod tests;
