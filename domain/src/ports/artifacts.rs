use std::future::Future;
use std::path::{Path, PathBuf};

use super::PortResult;
use crate::run::{Manifest, RunId};
use crate::ticket::TicketId;

/// Per run: the bundle of the agent's commits, the manifest and the engine's state, which is
/// the files of its session. A run's manifest is saved before anything else of it.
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

    /// Stores the git bundle at `bundle` as the run's.
    fn save_bundle(
        &self,
        run: &RunId,
        bundle: &Path,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Copies the run's bundle to `into`.
    fn fetch_bundle(&self, run: &RunId, into: &Path)
    -> impl Future<Output = PortResult<()>> + Send;

    /// Makes `bytes` what the store keeps of the engine's `file` from the byte `at` on: a file
    /// that grows is stored as it does.
    fn append_state(
        &self,
        run: &RunId,
        file: &Path,
        at: u64,
        bytes: &[u8],
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Stores `files`, relative to `root`, as the engine's whole state, in place of what the
    /// store kept of it. Returns how many bytes they hold.
    fn save_state(
        &self,
        run: &RunId,
        root: &Path,
        files: &[PathBuf],
    ) -> impl Future<Output = PortResult<u64>> + Send;

    /// The files of the engine's state, as they were named when stored.
    fn state_files(&self, run: &RunId) -> impl Future<Output = PortResult<Vec<PathBuf>>> + Send;

    /// What follows the byte `from` of the engine's `file`, a part of it at a time: empty at its
    /// end.
    fn read_state(
        &self,
        run: &RunId,
        file: &Path,
        from: u64,
    ) -> impl Future<Output = PortResult<Vec<u8>>> + Send;

    /// Erases all the store keeps of the run: its manifest, its bundle and its engine state,
    /// the transcript included. A run it does not have erases nothing.
    fn erase(&self, run: &RunId) -> impl Future<Output = PortResult<()>> + Send;
}
