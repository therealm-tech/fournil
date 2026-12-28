//! Laying a run's directory out on the operator side before anything runs in it: the ticket's
//! repository checked out, and the mirrors with their catalogue.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{CommitId, GitRemote, MirrorSpec, TargetSpec};
use serde::Serialize;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::tree;
use crate::{Shared, blocking};

pub const CATALOGUE: &str = "catalogue.json";
const CACHE: &str = "cache";
pub const ORIGIN: &str = "origin.git";
pub const WORKSPACE: &str = "workspace";
pub const MIRRORS: &str = "mirrors";

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error("writing the catalogue: {0}")]
    Catalogue(std::io::Error),
}

impl From<PrepareError> for PortError {
    fn from(error: PrepareError) -> Self {
        Self::Other(Box::new(error))
    }
}

/// One repository the agent may read, as `catalogue.json` lists it.
#[derive(Debug, Serialize)]
struct CatalogueEntry<'a> {
    repository: String,
    /// The bare repository to clone, relative to the catalogue.
    path: String,
    default_branch: &'a str,
    head: &'a CommitId,
    description: Option<&'a str>,
}

impl Shared {
    /// Fetches the operator-side cache `workspace` has of `repo`, then copies it to `into` with
    /// `pin` (a branch and its commit) as its `HEAD`. Fetches of one cache take turns.
    async fn copy_of(
        &self,
        workspace: Uuid,
        repo: &RepoRef,
        remote: &GitRemote,
        into: &Path,
        pin: Option<(&str, &CommitId)>,
    ) -> PortResult<()> {
        let cache = self.cache(workspace, repo)?;
        let _turn = self.turn(&cache).await;
        self.git.fetch(&cache, remote).await?;
        self.git.snapshot(&cache, into, pin).await?;
        Ok(())
    }

    /// Where the cache of `repo` lives: one for each workspace, so that none reads what the
    /// credentials of another fetched.
    fn cache(&self, workspace: Uuid, repo: &RepoRef) -> PortResult<PathBuf> {
        let base = self.config.root.join(CACHE).join(workspace.to_string());
        tree::repo_dir(&base, repo)
    }

    /// Erases every cache but those of the repositories `attached` to each workspace, waiting for
    /// a fetch of one under way. One that cannot be erased is left for the next time.
    pub async fn keep_only(&self, attached: &BTreeSet<(Uuid, RepoRef)>) -> PortResult<()> {
        let kept: BTreeSet<_> = attached
            .iter()
            .filter_map(|(workspace, repo)| self.cache(*workspace, repo).ok())
            .collect();
        let root = self.config.root.join(CACHE);
        for cache in blocking(move || tree::repositories(&root)).await? {
            if kept.contains(&cache) {
                continue;
            }
            let _turn = self.turn(&cache).await;
            let removing = cache.clone();
            match blocking(move || tree::remove(&removing)).await {
                Ok(()) => {
                    info!(cache = %cache.display(), "no workspace attaches the repository, its mirror is erased");
                }
                Err(error) => warn!(cache = %cache.display(), %error, "cannot erase the mirror"),
            }
        }
        Ok(())
    }

    /// The turn of `cache`, which its fetches and its removal take one after the other.
    async fn turn(&self, cache: &Path) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.fetch_locks.lock().await;
            Arc::clone(locks.entry(cache.to_owned()).or_default())
        };
        lock.lock_owned().await
    }

    /// Checks the target's `checkout` out in `run_dir/workspace` for the workspace `owner`, on `branch` or detached.
    pub async fn workspace(
        &self,
        owner: Uuid,
        run_dir: &Path,
        target: &TargetSpec,
        branch: Option<&str>,
    ) -> PortResult<PathBuf> {
        let origin = run_dir.join(ORIGIN);
        self.copy_of(owner, &target.repo, &target.remote, &origin, None)
            .await?;
        let workspace = run_dir.join(WORKSPACE);
        self.git
            .run(
                run_dir,
                &[
                    "clone",
                    "--quiet",
                    "--no-checkout",
                    &origin.display().to_string(),
                    &workspace.display().to_string(),
                ],
            )
            .await?;
        let remote_branch = format!("refs/remotes/origin/{}^{{commit}}", target.checkout);
        let start = match self
            .git
            .run(
                &workspace,
                &["rev-parse", "--verify", "--quiet", &remote_branch],
            )
            .await
        {
            Ok(commit) => commit,
            Err(_) => {
                self.git
                    .run(
                        &workspace,
                        &[
                            "rev-parse",
                            "--verify",
                            &format!("{}^{{commit}}", target.checkout),
                        ],
                    )
                    .await?
            }
        };
        let checkout = match branch {
            Some(branch) => vec!["checkout", "--quiet", "-B", branch, &start],
            None => vec!["checkout", "--quiet", "--detach", &start],
        };
        self.git.run(&workspace, &checkout).await?;
        debug!(workspace = %workspace.display(), ?branch, start, "workspace checked out");
        Ok(workspace)
    }

    /// Copies each mirror of the workspace `owner` at its head into `run_dir/mirrors`, lists them in its catalogue,
    /// and leaves the whole directory read-only.
    pub async fn mirrors(
        &self,
        owner: Uuid,
        run_dir: &Path,
        mirrors: &[MirrorSpec],
    ) -> PortResult<PathBuf> {
        let dir = run_dir.join(MIRRORS);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(PrepareError::Catalogue)?;
        let mut catalogue = Vec::with_capacity(mirrors.len());
        for mirror in mirrors {
            let into = tree::repo_dir(&dir, &mirror.repo)?;
            self.copy_of(
                owner,
                &mirror.repo,
                &mirror.remote,
                &into,
                Some((&mirror.default_branch, &mirror.head)),
            )
            .await?;
            catalogue.push(CatalogueEntry {
                repository: mirror.repo.to_string(),
                path: into
                    .strip_prefix(&dir)
                    .unwrap_or(&into)
                    .display()
                    .to_string(),
                default_branch: &mirror.default_branch,
                head: &mirror.head,
                description: mirror.description.as_deref(),
            });
        }
        let json = serde_json::to_vec_pretty(&catalogue).map_err(|e| PortError::Other(e.into()))?;
        tokio::fs::write(dir.join(CATALOGUE), json)
            .await
            .map_err(PrepareError::Catalogue)?;
        let read_only = dir.clone();
        tokio::task::spawn_blocking(move || tree::make_read_only(&read_only))
            .await
            .map_err(|e| PortError::Other(e.into()))?
            .map_err(PrepareError::Catalogue)?;
        debug!(mirrors = mirrors.len(), dir = %dir.display(), "mirrors ready");
        Ok(dir)
    }
}
