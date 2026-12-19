//! Artifact store kept in a local directory: one directory per run under `runs/`, holding
//! `manifest.json`, or `release.json` for a release run, the git bundle `bundle` and the
//! engine's state in `engine/`.

use std::io;
use std::path::{Path, PathBuf};

use domain::ports::artifacts::ArtifactStore;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{Manifest, ReleaseManifest, RunId};
use domain::ticket::TicketId;
use serde::de::DeserializeOwned;
use tracing::debug;

const RUNS: &str = "runs";
const MANIFEST: &str = "manifest.json";
const RELEASE_MANIFEST: &str = "release.json";
const BUNDLE: &str = "bundle";
const ENGINE: &str = "engine";

#[derive(Debug, thiserror::Error)]
enum StoreError {
    #[error("{action} {path}: {source}")]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    #[error("unreadable manifest {path}: {source}")]
    Manifest {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("not a valid run id: {0:?}")]
    RunId(String),
}

fn io_error(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> PortError {
    let path = path.to_owned();
    move |source| {
        if source.kind() == io::ErrorKind::NotFound {
            PortError::NotFound(path.display().to_string())
        } else {
            PortError::Other(Box::new(StoreError::Io {
                action,
                path,
                source,
            }))
        }
    }
}

#[derive(Debug, Clone)]
pub struct LocalArtifactStore {
    root: PathBuf,
}

impl LocalArtifactStore {
    /// A store rooted at `root`, made absolute: the engine's state directory is handed to a
    /// process running elsewhere.
    ///
    /// # Errors
    ///
    /// The current directory cannot be read to resolve a relative `root`.
    pub fn new(root: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self {
            root: std::path::absolute(root)?,
        })
    }

    fn run_dir(&self, run: &RunId) -> PortResult<PathBuf> {
        let id = run.0.as_str();
        let valid = !id.is_empty()
            && id != "."
            && id != ".."
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if valid {
            Ok(self.root.join(RUNS).join(id))
        } else {
            Err(PortError::Other(Box::new(StoreError::RunId(id.to_owned()))))
        }
    }

    /// Where the engine keeps the run's state, created by nothing: what a reader of the store
    /// looks into, such as `fournil ui` reading a transcript.
    ///
    /// # Errors
    ///
    /// A run id that is not a single path segment of letters, digits, `-`, `_` and `.`.
    pub fn engine_state_path(&self, run: &RunId) -> PortResult<PathBuf> {
        Ok(self.run_dir(run)?.join(ENGINE))
    }

    async fn created_run_dir(&self, run: &RunId) -> PortResult<PathBuf> {
        let dir = self.run_dir(run)?;
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(io_error("creating", &dir))?;
        Ok(dir)
    }

    async fn read_manifest<T: DeserializeOwned>(path: &Path) -> PortResult<Option<T>> {
        let bytes = match tokio::fs::read(path).await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error("reading", path)(e)),
        };
        serde_json::from_slice(&bytes).map(Some).map_err(|source| {
            PortError::Other(Box::new(StoreError::Manifest {
                path: path.to_owned(),
                source,
            }))
        })
    }

    /// The manifests of every run that `keep` accepts, oldest first.
    async fn select(&self, keep: impl Fn(&Manifest) -> bool) -> PortResult<Vec<Manifest>> {
        let mut manifests: Vec<Manifest> = self.read_all(MANIFEST, keep).await?;
        manifests.sort_by(|a, b| (a.started_at, &a.run).cmp(&(b.started_at, &b.run)));
        Ok(manifests)
    }

    /// Each run's `file` that `keep` accepts, in no set order.
    async fn read_all<T: DeserializeOwned>(
        &self,
        file: &str,
        keep: impl Fn(&T) -> bool,
    ) -> PortResult<Vec<T>> {
        let runs = self.root.join(RUNS);
        let mut entries = match tokio::fs::read_dir(&runs).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_error("listing", &runs)(e)),
        };
        let mut read = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(io_error("listing", &runs))?
        {
            if let Some(manifest) = Self::read_manifest(&entry.path().join(file)).await?
                && keep(&manifest)
            {
                read.push(manifest);
            }
        }
        Ok(read)
    }

    /// Writes `bytes` beside `path`, then renames: a reader never sees half a file.
    async fn replace(path: &Path, bytes: &[u8]) -> PortResult<()> {
        let partial = path.with_extension("partial");
        tokio::fs::write(&partial, bytes)
            .await
            .map_err(io_error("writing", &partial))?;
        tokio::fs::rename(&partial, path)
            .await
            .map_err(io_error("renaming", &partial))
    }
}

impl ArtifactStore for LocalArtifactStore {
    async fn save_manifest(&self, manifest: &Manifest) -> PortResult<()> {
        let path = self.created_run_dir(&manifest.run).await?.join(MANIFEST);
        let json = serde_json::to_vec_pretty(manifest).map_err(|e| PortError::Other(e.into()))?;
        Self::replace(&path, &json).await?;
        debug!(run = %manifest.run, path = %path.display(), "manifest saved");
        Ok(())
    }

    async fn manifest(&self, run: &RunId) -> PortResult<Option<Manifest>> {
        Self::read_manifest(&self.run_dir(run)?.join(MANIFEST)).await
    }

    async fn manifests(&self, ticket: &TicketId) -> PortResult<Vec<Manifest>> {
        let manifests = self.select(|m| m.ticket == *ticket).await?;
        debug!(%ticket, runs = manifests.len(), "manifests of a ticket listed");
        Ok(manifests)
    }

    async fn manifests_since(&self, since: jiff::Timestamp) -> PortResult<Vec<Manifest>> {
        let manifests = self.select(|m| m.started_at >= since).await?;
        debug!(%since, runs = manifests.len(), "recent manifests listed");
        Ok(manifests)
    }

    async fn milestone_manifests(
        &self,
        repo: &RepoRef,
        milestone: &str,
    ) -> PortResult<Vec<Manifest>> {
        let manifests = self
            .select(|m| m.ticket.repo == *repo && m.milestone.as_deref() == Some(milestone))
            .await?;
        debug!(%repo, milestone, runs = manifests.len(), "manifests of a milestone listed");
        Ok(manifests)
    }

    async fn save_release_manifest(&self, manifest: &ReleaseManifest) -> PortResult<()> {
        let path = self
            .created_run_dir(&manifest.run)
            .await?
            .join(RELEASE_MANIFEST);
        let json = serde_json::to_vec_pretty(manifest).map_err(|e| PortError::Other(e.into()))?;
        Self::replace(&path, &json).await?;
        debug!(run = %manifest.run, path = %path.display(), "release manifest saved");
        Ok(())
    }

    async fn release_manifests_since(
        &self,
        since: jiff::Timestamp,
    ) -> PortResult<Vec<ReleaseManifest>> {
        let mut manifests: Vec<ReleaseManifest> = self
            .read_all(RELEASE_MANIFEST, |m: &ReleaseManifest| {
                m.started_at >= since
            })
            .await?;
        manifests.sort_by(|a, b| (a.started_at, &a.run).cmp(&(b.started_at, &b.run)));
        debug!(%since, runs = manifests.len(), "recent release manifests listed");
        Ok(manifests)
    }

    async fn save_bundle(&self, run: &RunId, bundle: &Path) -> PortResult<()> {
        let path = self.created_run_dir(run).await?.join(BUNDLE);
        let bytes = tokio::fs::read(bundle)
            .await
            .map_err(io_error("reading", bundle))?;
        Self::replace(&path, &bytes).await?;
        debug!(%run, from = %bundle.display(), "bundle saved");
        Ok(())
    }

    async fn fetch_bundle(&self, run: &RunId, into: &Path) -> PortResult<()> {
        let path = self.run_dir(run)?.join(BUNDLE);
        tokio::fs::copy(&path, into)
            .await
            .map_err(io_error("copying", &path))?;
        debug!(%run, into = %into.display(), "bundle fetched");
        Ok(())
    }

    async fn engine_state_dir(&self, run: &RunId) -> PortResult<PathBuf> {
        let dir = self.run_dir(run)?.join(ENGINE);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(io_error("creating", &dir))?;
        Ok(dir)
    }

    async fn erase(&self, run: &RunId) -> PortResult<()> {
        let dir = self.run_dir(run)?;
        match tokio::fs::remove_dir_all(&dir).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(io_error("erasing", &dir)(error))
            }
            _ => {
                debug!(%run, dir = %dir.display(), "run erased");
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use domain::budget::{Tokens, Usage};
    use domain::outcome::Role;
    use domain::run::{CommitId, Model, Usd};
    use domain::ticket::IssueNumber;

    use super::*;

    fn ticket(issue: u64) -> TicketId {
        TicketId {
            repo: RepoRef::new("github", "acme/shop"),
            issue: IssueNumber(issue),
        }
    }

    fn manifest(run: &str, issue: u64, started_at: &str) -> Manifest {
        Manifest {
            run: RunId(run.into()),
            ticket: ticket(issue),
            role: Role::Author,
            milestone: Some("1.2.0".into()),
            charge: None,
            model: Model("claude-opus-5-5".into()),
            base: CommitId("abc123".into()),
            mirrors: Vec::new(),
            session: None,
            usage: Usage::default(),
            started_at: started_at.parse().unwrap(),
            ended_at: None,
            end: None,
            bundle: None,
        }
    }

    fn store() -> (tempfile::TempDir, LocalArtifactStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalArtifactStore::new(dir.path()).unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn erases_a_run_with_its_engine_state() {
        let (_dir, store) = store();
        store
            .save_manifest(&manifest("r1", 1, "2026-12-13T10:00:00Z"))
            .await
            .unwrap();
        let state = store.engine_state_dir(&RunId("r1".into())).await.unwrap();
        std::fs::write(state.join("transcript.jsonl"), "{}").unwrap();

        store.erase(&RunId("r1".into())).await.unwrap();

        assert_eq!(store.manifest(&RunId("r1".into())).await.unwrap(), None);
        assert!(!state.exists());
    }

    fn release(run: &str, started_at: &str) -> ReleaseManifest {
        ReleaseManifest {
            run: RunId(run.into()),
            repo: RepoRef::new("github", "acme/shop"),
            version: "1.2.0".parse().unwrap(),
            workspace: uuid::Uuid::nil(),
            started_at: started_at.parse().unwrap(),
        }
    }

    #[tokio::test]
    async fn lists_the_release_runs_started_since_a_time() {
        let (_dir, store) = store();
        for saved in [
            release("early", "2026-12-13T09:00:00Z"),
            release("late", "2026-12-13T11:00:00Z"),
        ] {
            store.save_release_manifest(&saved).await.unwrap();
        }

        let since = store
            .release_manifests_since("2026-12-13T10:00:00Z".parse().unwrap())
            .await
            .unwrap();

        assert_eq!(since, [release("late", "2026-12-13T11:00:00Z")]);
    }

    #[tokio::test]
    async fn keeps_release_runs_out_of_the_ticket_runs() {
        let (_dir, store) = store();
        store
            .save_release_manifest(&release("rel", "2026-12-13T11:00:00Z"))
            .await
            .unwrap();

        let runs = store
            .manifests_since("2026-12-13T10:00:00Z".parse().unwrap())
            .await
            .unwrap();

        assert_eq!(runs, []);
    }

    #[tokio::test]
    async fn erasing_a_run_it_does_not_have_changes_nothing() {
        let (_dir, store) = store();

        let erased = store.erase(&RunId("r1".into())).await;

        assert!(erased.is_ok());
    }

    #[tokio::test]
    async fn reads_back_a_saved_manifest() {
        let (_dir, store) = store();
        let saved = manifest("r1", 1, "2026-12-13T10:00:00Z");
        store.save_manifest(&saved).await.unwrap();

        let read = store.manifest(&RunId("r1".into())).await;

        assert_eq!(read.unwrap(), Some(saved));
    }

    #[tokio::test]
    async fn keeps_the_last_manifest_saved_for_a_run() {
        let (_dir, store) = store();
        let mut saved = manifest("r1", 1, "2026-12-13T10:00:00Z");
        store.save_manifest(&saved).await.unwrap();
        saved.usage = Usage {
            tokens: Tokens(30_000),
            cost: None,
        };
        store.save_manifest(&saved).await.unwrap();

        let read = store.manifest(&RunId("r1".into())).await;

        assert_eq!(read.unwrap().map(|m| m.usage), Some(saved.usage));
    }

    #[tokio::test]
    async fn reads_a_manifest_written_before_runs_counted_tokens() {
        let (dir, store) = store();
        let mut old = serde_json::to_value(manifest("r1", 1, "2026-12-13T10:00:00Z")).unwrap();
        old.as_object_mut().unwrap().remove("tokens");
        old["cost"] = serde_json::json!(1.5);
        let run_dir = dir.path().join(RUNS).join("r1");
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::write(run_dir.join(MANIFEST), old.to_string()).unwrap();

        let read = store.manifest(&RunId("r1".into())).await;

        assert_eq!(
            read.unwrap().map(|m| m.usage),
            Some(Usage {
                tokens: Tokens(0),
                cost: Some(Usd(1.5)),
            })
        );
    }

    #[tokio::test]
    async fn has_no_manifest_for_an_unknown_run() {
        let (_dir, store) = store();

        let read = store.manifest(&RunId("r1".into())).await;

        assert_eq!(read.unwrap(), None);
    }

    #[tokio::test]
    async fn lists_the_runs_of_one_ticket_oldest_first() {
        let (_dir, store) = store();
        for m in [
            manifest("r3", 1, "2026-12-13T12:00:00Z"),
            manifest("r2", 2, "2026-12-13T11:00:00Z"),
            manifest("r1", 1, "2026-12-13T10:00:00Z"),
        ] {
            store.save_manifest(&m).await.unwrap();
        }

        let runs = store.manifests(&ticket(1)).await;

        let ids: Vec<_> = runs.unwrap().into_iter().map(|m| m.run.0).collect();
        assert_eq!(ids, ["r1", "r3"]);
    }

    #[tokio::test]
    async fn lists_the_runs_started_since_a_moment_whatever_their_ticket() {
        let (_dir, store) = store();
        for m in [
            manifest("r3", 2, "2026-12-13T12:00:00Z"),
            manifest("r2", 1, "2026-12-13T11:00:00Z"),
            manifest("r1", 1, "2026-12-12T23:59:59Z"),
        ] {
            store.save_manifest(&m).await.unwrap();
        }

        let runs = store
            .manifests_since("2026-12-13T00:00:00Z".parse().unwrap())
            .await;

        let ids: Vec<_> = runs.unwrap().into_iter().map(|m| m.run.0).collect();
        assert_eq!(ids, ["r2", "r3"]);
    }

    #[tokio::test]
    async fn lists_the_runs_of_a_milestone_of_one_repository() {
        let (_dir, store) = store();
        let mut other_milestone = manifest("r2", 1, "2026-12-13T11:00:00Z");
        other_milestone.milestone = Some("1.3.0".into());
        let mut other_repo = manifest("r3", 1, "2026-12-13T12:00:00Z");
        other_repo.ticket.repo = RepoRef::new("github", "acme/blog");
        for m in [
            manifest("r1", 1, "2026-12-13T10:00:00Z"),
            other_milestone,
            other_repo,
            manifest("r4", 2, "2026-12-13T13:00:00Z"),
        ] {
            store.save_manifest(&m).await.unwrap();
        }

        let runs = store
            .milestone_manifests(&RepoRef::new("github", "acme/shop"), "1.2.0")
            .await;

        let ids: Vec<_> = runs.unwrap().into_iter().map(|m| m.run.0).collect();
        assert_eq!(ids, ["r1", "r4"]);
    }

    #[tokio::test]
    async fn lists_no_run_in_an_empty_store() {
        let (_dir, store) = store();

        let runs = store.manifests(&ticket(1)).await;

        assert_eq!(runs.unwrap(), Vec::<Manifest>::new());
    }

    #[tokio::test]
    async fn hands_back_a_saved_bundle() {
        let (dir, store) = store();
        let bundle = dir.path().join("agent.bundle");
        std::fs::write(&bundle, b"# v2 git bundle").unwrap();
        store
            .save_bundle(&RunId("r1".into()), &bundle)
            .await
            .unwrap();
        let fetched = dir.path().join("fetched.bundle");

        store
            .fetch_bundle(&RunId("r1".into()), &fetched)
            .await
            .unwrap();

        assert_eq!(std::fs::read(&fetched).unwrap(), b"# v2 git bundle");
    }

    #[tokio::test]
    async fn reports_a_missing_bundle_as_not_found() {
        let (dir, store) = store();

        let result = store
            .fetch_bundle(&RunId("r1".into()), &dir.path().join("fetched.bundle"))
            .await;

        assert!(matches!(result, Err(PortError::NotFound(_))));
    }

    #[tokio::test]
    async fn creates_the_engine_state_directory_of_a_run_inside_the_store() {
        let (dir, store) = store();

        let state = store.engine_state_dir(&RunId("r1".into())).await.unwrap();

        assert!(state.is_dir());
        assert!(state.is_absolute());
        assert!(state.starts_with(dir.path()));
    }

    #[test]
    fn names_the_engine_state_of_a_run_without_creating_it() {
        let (dir, store) = store();

        let state = store.engine_state_path(&RunId("r1".into())).unwrap();

        assert_eq!(state, dir.path().join("runs/r1/engine"));
        assert!(!state.exists());
    }

    #[test]
    fn refuses_to_name_the_engine_state_outside_the_store() {
        let (_dir, store) = store();

        let state = store.engine_state_path(&RunId("../escape".into()));

        assert!(matches!(state, Err(PortError::Other(_))));
    }

    #[tokio::test]
    async fn refuses_a_run_id_that_would_leave_the_store() {
        let (_dir, store) = store();

        let results = [
            store.manifest(&RunId("../escape".into())).await,
            store.manifest(&RunId("..".into())).await,
            store.manifest(&RunId(String::new())).await,
        ];

        assert!(
            results
                .iter()
                .all(|r| matches!(r, Err(PortError::Other(_))))
        );
    }
}
