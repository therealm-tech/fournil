//! Erases what a deleted workspace's runs left, before each tick: the purges its
//! deletion recorded, one per stay of a repository in it.

use std::collections::BTreeSet;
use std::future::Future;

use domain::ports::PortResult;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::runner::Runs;
use domain::repo::RepoRef;
use domain::run::{Manifest, RunId};
use store_postgres::purges::{Purge, Purges};
use tracing::{info, warn};
use uuid::Uuid;

/// The runner's own copy of a repository, outside any run: the mirror it keeps for a workspace.
/// The publisher erases its clones by itself.
#[cfg_attr(test, mockall::automock)]
pub trait Copies: Send + Sync {
    fn forget(
        &self,
        workspace: Uuid,
        repo: &RepoRef,
    ) -> impl Future<Output = PortResult<()>> + Send;
}

/// Those of a process that may have no runner, and so no copy.
impl<C: Copies> Copies for Option<C> {
    async fn forget(&self, workspace: Uuid, repo: &RepoRef) -> PortResult<()> {
        match self {
            Some(copies) => copies.forget(workspace, repo).await,
            None => Ok(()),
        }
    }
}

pub struct Purger<R, A, C> {
    purges: Purges,
    asked: R,
    artifacts: A,
    copies: C,
}

impl<R: Runs, A: ArtifactStore, C: Copies> Purger<R, A, C> {
    pub fn new(purges: Purges, asked: R, artifacts: A, copies: C) -> Self {
        Self {
            purges,
            asked,
            artifacts,
            copies,
        }
    }

    /// Takes every pending purge, each done once all it names is gone: one that fails is taken
    /// again on the next tick, and erases again what it already did, which changes nothing.
    pub async fn purge(&self, now: jiff::Timestamp) {
        let pending = match self.purges.pending().await {
            Ok(pending) => pending,
            Err(error) => {
                warn!(%error, "cannot read the purges");
                return;
            }
        };
        for purge in pending {
            match self.erase(&purge).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    warn!(purge = %purge.id, forge = purge.forge, repository = purge.path, %error, "cannot purge, trying again on the next tick");
                    continue;
                }
            }
            match self.purges.done(purge.id, now).await {
                Ok(()) => info!(
                    workspace = %purge.workspace_id,
                    forge = purge.forge,
                    repository = purge.path,
                    "purged"
                ),
                Err(error) => warn!(purge = %purge.id, %error, "cannot mark the purge done"),
            }
        }
    }

    /// Whether all the purge names is gone: a run still going is stopped first, and waited for
    /// until a later tick.
    async fn erase(&self, purge: &Purge) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
        let repo = RepoRef::new(&purge.forge, &purge.path);
        let mut going = false;
        // Those of its other repositories too: one that starts copies the mirror of this one again.
        for filed in self.asked.list().await? {
            if filed.ended || filed.workspace != purge.workspace_id {
                continue;
            }
            going = true;
            if filed.stopping.is_none() {
                info!(run = %filed.run, %repo, "the run's workspace is deleted, cancelling it");
                self.asked.cancel(&filed.run).await?;
            }
        }
        if going {
            return Ok(false);
        }
        let runs = self.runs(purge, &repo).await?;
        for run in &runs {
            self.artifacts.erase(run).await?;
        }
        self.copies.forget(purge.workspace_id, &repo).await?;
        Ok(true)
    }

    /// The runs the deleted workspace made on `repo` during the purge's stay.
    async fn runs(&self, purge: &Purge, repo: &RepoRef) -> PortResult<BTreeSet<RunId>> {
        Ok(self
            .artifacts
            .manifests_since(purge.attached_at)
            .await?
            .into_iter()
            .filter(|run| run.ticket.repo == *repo && made_during(run, purge))
            .map(|run| run.run)
            .collect())
    }
}

fn during(at: jiff::Timestamp, purge: &Purge) -> bool {
    at >= purge.attached_at && at < purge.detached_at
}

/// Whether the deleted workspace made `run` during its stay: the workspace the run counted
/// against, or for a run that recorded none, when it started.
fn made_during(run: &Manifest, purge: &Purge) -> bool {
    match &run.charge {
        Some(charge) => charge.workspace == purge.workspace_id,
        None => during(run.started_at, purge),
    }
}

#[cfg(test)]
mod tests;
