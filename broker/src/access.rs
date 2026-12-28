//! The runs' accesses as the scheduler opens them, for every replica of the broker.

use std::fmt::Write as _;

use domain::outcome::Role;
use domain::ports::broker::{BrokerAccess, BrokerAccesses, Grant};
use domain::ports::{PortError, PortResult};
use domain::run::RunId;
use domain::secret::Secret;
use rand::Rng as _;
use store_postgres::accounts::StoreError;
use store_postgres::broker::Broker;

use crate::digest;

/// The runs' accesses to the broker they reach at one URL.
#[derive(Debug, Clone)]
pub struct RunAccesses {
    store: Broker,
    url: String,
}

impl RunAccesses {
    /// The accesses in `store`, to the MCP endpoint `url`.
    #[must_use]
    pub fn new(store: Broker, url: impl Into<String>) -> Self {
        Self {
            store,
            url: url.into(),
        }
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

fn unavailable(error: StoreError) -> PortError {
    PortError::Transient(Box::new(error))
}

impl BrokerAccesses for RunAccesses {
    async fn open(&self, grant: &Grant) -> PortResult<BrokerAccess> {
        if grant.role != Role::Author {
            return Err(PortError::Denied(
                "only an author run reaches the broker".to_owned(),
            ));
        }
        let token = new_token();
        let unread = self
            .store
            .open(grant, &digest(token.expose()))
            .await
            .map_err(unavailable)?;
        tracing::info!(run = %grant.run, unread = unread.len(), "run admitted to the broker");
        Ok(BrokerAccess {
            url: self.url.clone(),
            token,
            unread,
        })
    }

    async fn started(&self, run: &RunId) -> PortResult<()> {
        self.store.started(run).await.map_err(unavailable)
    }

    async fn sweep(&self) -> PortResult<()> {
        let swept = self.store.sweep().await.map_err(unavailable)?;
        if swept > 0 {
            tracing::debug!(swept, "accesses of runs no longer filed deleted");
        }
        Ok(())
    }
}
