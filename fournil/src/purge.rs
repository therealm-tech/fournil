//! Erases what a deleted workspace's runs left, before each tick: the purges its
//! deletion recorded, one per stay of a repository in it.

use std::collections::BTreeSet;
use std::future::Future;

use domain::ports::PortResult;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::runner::Runner;
use domain::repo::RepoRef;
use domain::run::{Manifest, RunId};
use store_postgres::purges::{Purge, Purges};
use store_postgres::workspaces::Workspaces;
use tracing::{info, warn};

/// The runner's own copy of a repository, outside any run: its mirror. The publisher erases its
/// clones by itself.
#[cfg_attr(test, mockall::automock)]
pub trait Copies: Send + Sync {
    fn forget(&self, repo: &RepoRef) -> impl Future<Output = PortResult<()>> + Send;
}

pub struct Purger<R, A, C> {
    purges: Purges,
    workspaces: Workspaces,
    runner: R,
    artifacts: A,
    copies: C,
}

impl<R: Runner, A: ArtifactStore, C: Copies> Purger<R, A, C> {
    pub fn new(purges: Purges, workspaces: Workspaces, runner: R, artifacts: A, copies: C) -> Self {
        Self {
            purges,
            workspaces,
            runner,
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
            if let Err(error) = self.erase(&purge).await {
                warn!(purge = %purge.id, forge = purge.forge, repository = purge.path, %error, "cannot purge, trying again on the next tick");
                continue;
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

    async fn erase(&self, purge: &Purge) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let repo = RepoRef::new(&purge.forge, &purge.path);
        let active = self.runner.list_active().await?;
        let runs = self.runs(purge, &repo).await?;
        for run in runs.iter().filter(|run| active.contains(run)) {
            info!(%run, %repo, "the run's workspace is deleted, cancelling it");
            self.runner.cancel(run).await?;
        }
        for run in &runs {
            self.artifacts.erase(run).await?;
        }
        let held = self
            .workspaces
            .holdings()
            .await?
            .iter()
            .any(|h| h.forge == purge.forge && h.path == purge.path);
        if !held {
            self.copies.forget(&repo).await?;
        }
        Ok(())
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
