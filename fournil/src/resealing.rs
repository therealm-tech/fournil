//! Says what the seal of the credentials to the current public key did.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use store_postgres::accounts::StoreResult;
use store_postgres::resealing::Resealed;
use tracing::{info, warn};
use uuid::Uuid;

/// Reports each credential that does not open once.
pub struct ResealReport {
    /// Whose credentials they are, as the logs name them.
    what: &'static str,
    reported: Mutex<HashSet<Uuid>>,
}

impl ResealReport {
    pub fn new(what: &'static str) -> Self {
        Self {
            what,
            reported: Mutex::default(),
        }
    }

    pub fn log(&self, done: StoreResult<Resealed>) {
        let what = self.what;
        let done = match done {
            Ok(done) => done,
            Err(error) => {
                warn!(what, %error, "cannot seal the credentials again");
                return;
            }
        };
        if done.resealed > 0 {
            info!(
                what,
                resealed = done.resealed,
                "credentials sealed again to the public key"
            );
        }
        let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        for unopened in done.unopened {
            if reported.insert(unopened.id) {
                warn!(
                    what,
                    workspace = %unopened.workspace,
                    id = %unopened.id,
                    error = %unopened.error,
                    "cannot seal a credential again to the public key"
                );
            }
        }
    }
}
