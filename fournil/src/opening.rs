//! The publisher's second loop: it opens the tickets people ask for through the API, each on the
//! forge connection of its own workspace.

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use domain::ports::forge::{Holders, Tickets};
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::ticket::{DependencyStatus, TicketDraft};
use domain::ticket_request::Opening;
use store_postgres::ticket_requests::{Claimed, TicketRequests};
use store_postgres::wakeups::Wakeups;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::forges::Forges;
use crate::publishing::pause;
use crate::ticking::chain;

/// How many workspaces are served at once.
const AT_ONCE: usize = 4;

/// How long finding the forges may take, then reading the dependencies, then opening the issue:
/// together, less than
/// [`store_postgres::ticket_requests::OPENED_WITHIN`].
const ROUTED_WITHIN: Duration = Duration::from_secs(5);
const CHECKED_WITHIN: Duration = Duration::from_secs(20);
const CREATED_WITHIN: Duration = Duration::from_secs(15);

/// Where each request finds the forges, routed again before it starts.
pub trait Routes: Send + Sync + 'static {
    fn routed(&self) -> impl Future<Output = PortResult<impl Holders + Tickets>> + Send;
}

impl Routes for Forges {
    async fn routed(&self) -> PortResult<impl Holders + Tickets> {
        self.pinned().await
    }
}

/// Opens the tickets asked for until `shutdown`, then ends those under way.
pub async fn serve(
    requests: &TicketRequests,
    mut filed: Wakeups,
    forges: Arc<impl Routes>,
    shutdown: &CancellationToken,
) {
    let mut under_way = JoinSet::new();
    while !shutdown.is_cancelled() {
        if under_way.len() < AT_ONCE {
            match requests.claim().await {
                Ok(Some(claimed)) => {
                    under_way.spawn(answer(requests.clone(), claimed, Arc::clone(&forges)));
                    continue;
                }
                Ok(None) => {}
                Err(error) => {
                    warn!(%error, "cannot read the tickets to open");
                    pause(shutdown).await;
                    continue;
                }
            }
        }
        let full = under_way.len() >= AT_ONCE;
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            Some(ended) = under_way.join_next() => {
                if let Err(error) = ended {
                    warn!(%error, "opening a ticket panicked");
                }
            }
            _ = filed.wait(), if !full => {
                if let Err(error) = requests.forget_old().await {
                    warn!(%error, "cannot delete the old ticket requests");
                }
            }
        }
    }
    while under_way.join_next().await.is_some() {}
}

async fn answer(requests: TicketRequests, claimed: Claimed, forges: Arc<impl Routes>) {
    let Claimed {
        id,
        workspace,
        draft,
    } = claimed;
    let opening = match tokio::time::timeout(ROUTED_WITHIN, forges.routed()).await {
        Ok(Ok(forge)) => open(&forge, workspace, &draft).await,
        Ok(Err(error)) => failed(&draft.repo, &error),
        Err(_) => Opening::Unavailable,
    };
    if let Opening::Opened { issue } = &opening {
        info!(request = %id, %workspace, repo = %draft.repo, %issue, "opened a ticket");
    } else {
        info!(request = %id, %workspace, repo = %draft.repo, ?opening, "opened no ticket");
    }
    if let Err(error) = requests.finish(id, &opening).await {
        warn!(request = %id, %error, "cannot tell how a ticket request ended");
    }
}

async fn open(forge: &(impl Holders + Tickets), workspace: Uuid, draft: &TicketDraft) -> Opening {
    if let Err(error) = draft.validate() {
        warn!(%workspace, repo = %draft.repo, %error, "refused a ticket the web UI let through");
        return Opening::Denied;
    }
    match tokio::time::timeout(CHECKED_WITHIN, refusal(forge, workspace, draft)).await {
        Ok(None) => {}
        Ok(Some(refusal)) => return refusal,
        Err(_) => return Opening::Unavailable,
    }
    match tokio::time::timeout(CREATED_WITHIN, forge.create(draft)).await {
        Ok(Ok(ticket)) => Opening::Opened {
            issue: ticket.issue,
        },
        // The forge refused: nothing was opened.
        Ok(Err(
            error @ (PortError::Denied(_) | PortError::NotFound(_) | PortError::RateLimited { .. }),
        )) => failed(&draft.repo, &error),
        Ok(Err(error)) => {
            warn!(repo = %draft.repo, error = chain(&error), "the forge failed while it opened an issue");
            Opening::Unconfirmed
        }
        Err(_) => Opening::Unconfirmed,
    }
}

/// Why the ticket may not be opened, `None` when it may.
async fn refusal(
    forge: &(impl Holders + Tickets),
    workspace: Uuid,
    draft: &TicketDraft,
) -> Option<Opening> {
    let repos = draft.depends_on.iter().map(|dependency| &dependency.repo);
    for repo in std::iter::once(&draft.repo).chain(repos) {
        // The request names its workspace: another's connection never serves it.
        if !matches!(forge.holder(repo), Ok(holder) if holder == workspace) {
            debug!(%workspace, %repo, "the workspace does not manage the repository");
            return Some(Opening::Denied);
        }
    }
    for dependency in &draft.depends_on {
        match forge.dependency(dependency).await {
            Ok(DependencyStatus::Open | DependencyStatus::Merged) => {}
            Ok(DependencyStatus::Closed | DependencyStatus::NotPlanned) => {
                return Some(Opening::ClosedDependency {
                    dependency: dependency.clone(),
                });
            }
            Err(PortError::NotFound(_)) => {
                return Some(Opening::MissingDependency {
                    dependency: dependency.clone(),
                });
            }
            Err(error) => return Some(failed(&dependency.repo, &error)),
        }
    }
    None
}

/// What a failure that opened nothing answers.
fn failed(repo: &RepoRef, error: &PortError) -> Opening {
    warn!(%repo, error = chain(error), "the forge opened no issue");
    match error {
        PortError::Denied(_) | PortError::NotFound(_) => Opening::Denied,
        _ => Opening::Unavailable,
    }
}
