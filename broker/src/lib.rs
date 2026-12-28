//! The broker through which the author runs of a project share facts while their tickets
//! advance in parallel. Each run reaches it as an MCP server over HTTP, with a token of its own;
//! every message, and every delivery, is an event of the log. A replica holds nothing: the
//! accesses and the messages are in the database, which several share.

mod access;
mod command;
mod listener;
mod server;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::event::EventId;
use domain::ports::broker::{BrokerMessage, Grant};
use domain::run::RunId;
use sha2::{Digest as _, Sha256};
use store_postgres::accounts::{StoreError, StoreResult};
use store_postgres::broker::{Answer, Broker};
use store_postgres::leases::TokenDigest;
use tokio::sync::Semaphore;

pub use crate::access::RunAccesses;
pub use crate::command::{Args, CommandError, serve};
pub use crate::server::{bind, bind_loopback, serve_runs, url};

/// The longest message, in bytes: a fact, not a document.
pub const MAX_MESSAGE_BYTES: usize = 2048;
/// How many messages one run may post.
pub const MAX_MESSAGES_PER_RUN: i64 = 10;
/// The calls of one run a replica answers at once.
const MAX_CALLS: usize = 4;
/// The connections of a replica.
const CONNECTIONS: u32 = 10;
/// The most tokens looked up at once, below [`CONNECTIONS`]: requests without a valid one, which
/// cost nothing to make, never take the connections of the calls let in. They wait in the same
/// queue, where one address has [`listener::MAX_CONNECTIONS_PER_SOURCE`] of them at most.
const LOOKUPS: usize = 4;
/// How long the server lets a statement run: past the five seconds an append waits for its turn.
const STATEMENT: Duration = Duration::from_secs(8);

fn digest(token: &str) -> TokenDigest {
    Sha256::digest(token.as_bytes()).into()
}

/// Whether `token` is written as those the scheduler draws are: another needs no lookup.
fn well_formed(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Why the broker refuses a call, worded for the agent.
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
    #[error("other calls of this run are still under way: call again once they end")]
    Busy,
    #[error("this run is not admitted to the broker")]
    Ended,
    /// Fournil's own logs say why: the agent has no use for the database's errors.
    #[error("the broker cannot reach its log")]
    Log(#[from] StoreError),
}

struct Inner {
    store: Broker,
    url: String,
    lookups: Semaphore,
    /// The calls under way of each run, through this replica.
    calls: Mutex<HashMap<RunId, usize>>,
}

/// A replica of the broker. Cloning it shares it.
#[derive(Clone)]
pub struct MessageBroker {
    inner: Arc<Inner>,
}

/// The place of one call among those of its run.
struct Slot<'a> {
    broker: &'a MessageBroker,
    run: &'a RunId,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut calls = self.broker.lock_calls();
        if let Some(under_way) = calls.get_mut(self.run) {
            *under_way -= 1;
            if *under_way == 0 {
                calls.remove(self.run);
            }
        }
    }
}

impl MessageBroker {
    /// A replica the runs reach at `url`, on connections of its own to the database of `store`.
    #[must_use]
    pub fn new(store: &Broker, url: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                store: store.apart(CONNECTIONS, STATEMENT),
                url: url.into(),
                lookups: Semaphore::new(LOOKUPS),
                calls: Mutex::default(),
            }),
        }
    }

    /// Where the runs reach the broker.
    pub(crate) fn url(&self) -> &str {
        &self.inner.url
    }

    fn lock_calls(&self) -> std::sync::MutexGuard<'_, HashMap<RunId, usize>> {
        self.inner
            .calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` when the run already has the most calls under way it may.
    fn slot<'a>(&'a self, run: &'a RunId) -> Option<Slot<'a>> {
        let mut calls = self.lock_calls();
        let under_way = calls.entry(run.clone()).or_default();
        if *under_way >= MAX_CALLS {
            return None;
        }
        *under_way += 1;
        Some(Slot { broker: self, run })
    }

    /// The grant of the run in flight that holds `token`.
    pub(crate) async fn admitted(&self, token: &str) -> StoreResult<Option<Grant>> {
        if !well_formed(token) {
            return Ok(None);
        }
        let _permit = self.inner.lookups.acquire().await.ok();
        self.inner.store.admitted(&digest(token)).await
    }

    pub(crate) async fn post(&self, grant: &Grant, text: &str) -> Result<EventId, Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refusal::Empty);
        }
        if text.len() > MAX_MESSAGE_BYTES {
            return Err(Refusal::TooLong(text.len()));
        }
        let _slot = self.slot(&grant.run).ok_or(Refusal::Busy)?;
        let posted = self.inner.store.post(grant, text, MAX_MESSAGES_PER_RUN);
        let id = done(posted.await?)?;
        tracing::debug!(event_id = %id, run = %grant.run, ticket = %grant.ticket, "message posted");
        Ok(id)
    }

    /// Hands the run the messages its ticket has not read, and records that it read them.
    pub(crate) async fn deliver(&self, grant: &Grant) -> Result<Vec<BrokerMessage>, Refusal> {
        let _slot = self.slot(&grant.run).ok_or(Refusal::Busy)?;
        let unread = done(self.inner.store.deliver(grant).await?)?;
        tracing::debug!(run = %grant.run, ticket = %grant.ticket, messages = unread.len(), "messages delivered");
        Ok(unread)
    }
}

fn done<T>(answer: Answer<T>) -> Result<T, Refusal> {
    match answer {
        Answer::Done(done) => Ok(done),
        Answer::Ended => Err(Refusal::Ended),
        Answer::Spent => Err(Refusal::TooMany),
        Answer::Busy => Err(Refusal::Busy),
    }
}

#[cfg(test)]
mod tests;
