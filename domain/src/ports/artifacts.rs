use std::future::Future;
use std::path::{Path, PathBuf};

use super::PortResult;
use crate::repo::RepoRef;
use crate::run::{Manifest, ReleaseManifest, RunId};
use crate::ticket::TicketId;

/// Per run: the bundle of the agent's commits, the manifest and the engine's state, its
/// session transcript included.
#[cfg_attr(any(test, feature = "mock"), mockall::automock)]
pub trait ArtifactStore: Send + Sync {
    fn save_manifest(&self, manifest: &Manifest) -> impl Future<Output = PortResult<()>> + Send;

    fn manifest(&self, run: &RunId) -> impl Future<Output = PortResult<Option<Manifest>>> + Send;

    /// Every run of a ticket, oldest first: its spend and its attempts.
    fn manifests(
        &self,
        ticket: &TicketId,
    ) -> impl Future<Output = PortResult<Vec<Manifest>>> + Send;

    /// Every run started at or after `since`, whatever its ticket, oldest first: the daily cap.
    fn manifests_since(
        &self,
        since: jiff::Timestamp,
    ) -> impl Future<Output = PortResult<Vec<Manifest>>> + Send;

    /// Every run of the tickets of `repo` whose manifest names `milestone`, oldest first: the
    /// per-milestone cap.
    fn milestone_manifests(
        &self,
        repo: &RepoRef,
        milestone: &str,
    ) -> impl Future<Output = PortResult<Vec<Manifest>>> + Send;

    fn save_release_manifest(
        &self,
        manifest: &ReleaseManifest,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Every release run started at or after `since`, oldest first.
    fn release_manifests_since(
        &self,
        since: jiff::Timestamp,
    ) -> impl Future<Output = PortResult<Vec<ReleaseManifest>>> + Send;

    /// Stores the git bundle at `bundle` as the run's.
    fn save_bundle(
        &self,
        run: &RunId,
        bundle: &Path,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Copies the run's bundle to `into`.
    fn fetch_bundle(&self, run: &RunId, into: &Path)
    -> impl Future<Output = PortResult<()>> + Send;

    /// The directory the engine keeps its state in for this run, created if missing.
    fn engine_state_dir(&self, run: &RunId) -> impl Future<Output = PortResult<PathBuf>> + Send;

    /// Erases all the store keeps of the run: its manifests, its bundle and its engine state,
    /// the transcript included. A run it does not have erases nothing.
    fn erase(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;
}
