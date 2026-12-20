//! Erases what a deleted workspace's runs left on disk, before each tick: the purges its
//! deletion recorded, one per stay of a repository in it.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;

use domain::event::{EventKind, Payload};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::runner::Runner;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{Manifest, RunId};
use store_postgres::purges::{Purge, Purges};
use store_postgres::workspaces::Workspaces;
use tracing::{info, warn};

/// fournil's own copies of a repository, outside any run: the runner's mirror and the
/// publisher's clone.
#[cfg_attr(test, mockall::automock)]
pub trait Copies: Send + Sync {
    fn forget(&self, repo: &RepoRef) -> impl Future<Output = PortResult<()>> + Send;
}

/// A release run as the event log tells it: what a purge knows of one that recorded no
/// release manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastRelease {
    pub run: RunId,
    pub repo: RepoRef,
    pub started_at: jiff::Timestamp,
}

/// The release runs that ended, from the event log.
#[cfg_attr(test, mockall::automock)]
pub trait ReleaseHistory: Send + Sync {
    fn releases(&self) -> PortResult<Vec<PastRelease>>;
}

/// The release runs of the `run.ended` events in the log at `path`.
pub struct EventLogReleases {
    pub path: PathBuf,
}

impl ReleaseHistory for EventLogReleases {
    fn releases(&self) -> PortResult<Vec<PastRelease>> {
        let events = match event_log_jsonl::read_events(&self.path) {
            Ok(events) => events,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(PortError::Other(Box::new(error))),
        };
        Ok(events
            .into_iter()
            .filter_map(|event| match event.payload {
                Payload::Known(EventKind::RunEnded(ended)) if ended.issue.is_none() => {
                    Some(PastRelease {
                        run: RunId(ended.run_id),
                        repo: RepoRef::new(&ended.repository.forge, &ended.repository.repository),
                        started_at: ended.started_at,
                    })
                }
                _ => None,
            })
            .collect())
    }
}

pub struct Purger<R, A, C, H> {
    purges: Purges,
    workspaces: Workspaces,
    runner: R,
    artifacts: A,
    copies: C,
    history: H,
}

impl<R: Runner, A: ArtifactStore, C: Copies, H: ReleaseHistory> Purger<R, A, C, H> {
    pub fn new(
        purges: Purges,
        workspaces: Workspaces,
        runner: R,
        artifacts: A,
        copies: C,
        history: H,
    ) -> Self {
        Self {
            purges,
            workspaces,
            runner,
            artifacts,
            copies,
            history,
        }
    }

    /// Takes every pending purge, each done once its files are gone: one that fails is taken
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
}

impl<R: Runner, A: ArtifactStore, C: Copies, H: ReleaseHistory> Purger<R, A, C, H> {
    /// The runs the deleted workspace made on `repo` during the purge's stay: its ticket runs,
    /// its release runs, and the release runs that recorded no workspace but started then.
    async fn runs(&self, purge: &Purge, repo: &RepoRef) -> PortResult<BTreeSet<RunId>> {
        let mut runs: BTreeSet<RunId> = self
            .artifacts
            .manifests_since(purge.attached_at)
            .await?
            .into_iter()
            .filter(|run| run.ticket.repo == *repo && made_during(run, purge))
            .map(|run| run.run)
            .collect();
        let recorded = self
            .artifacts
            .release_manifests_since(purge.attached_at)
            .await?;
        runs.extend(
            recorded
                .iter()
                .filter(|release| release.repo == *repo && release.workspace == purge.workspace_id)
                .map(|release| release.run.clone()),
        );
        let recorded: BTreeSet<&RunId> = recorded.iter().map(|release| &release.run).collect();
        runs.extend(
            self.history
                .releases()?
                .into_iter()
                .filter(|past| {
                    past.repo == *repo
                        && during(past.started_at, purge)
                        && !recorded.contains(&past.run)
                })
                .map(|past| past.run),
        );
        Ok(runs)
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
