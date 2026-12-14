//! Laying a run's directory out before anything runs in it: the ticket's repository checked
//! out, the mirrors with their catalogue, then `mise install` from the ticket's repository.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{CommitId, GitRemote, MirrorSpec, TargetSpec};
use serde::Serialize;
use tokio::process::Command;
use tracing::debug;

use crate::Shared;
use crate::env::{BaseEnv, Env};
use crate::tree;

pub const CATALOGUE: &str = "catalogue.json";
const CACHE: &str = "cache";
const ORIGIN: &str = "origin.git";
pub const WORKSPACE: &str = "workspace";
pub const MIRRORS: &str = "mirrors";

/// Where mise looks for a project's tools, relative to the project.
const MISE_CONFIGS: &[&str] = &[
    "mise.toml",
    ".mise.toml",
    "mise/config.toml",
    ".mise/config.toml",
    ".config/mise.toml",
    ".config/mise/config.toml",
    ".tool-versions",
];

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error("cannot run {program}: {source}")]
    Spawn {
        program: PathBuf,
        source: std::io::Error,
    },
    #[error("mise {step} failed: {output}")]
    Mise { step: &'static str, output: String },
    #[error("unreadable `mise env --json`: {0}")]
    MiseEnv(serde_json::Error),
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
    /// Fetches the operator-side cache of `repo`, then copies it to `into` with
    /// `pin` (a branch and its commit) as its `HEAD`. Fetches of one repository take turns.
    async fn copy_of(
        &self,
        repo: &RepoRef,
        remote: &GitRemote,
        into: &Path,
        pin: Option<(&str, &CommitId)>,
    ) -> PortResult<()> {
        let cache = tree::repo_dir(&self.config.root.join(CACHE), repo)?;
        let lock = {
            let mut locks = self.fetch_locks.lock().await;
            Arc::clone(locks.entry(cache.clone()).or_default())
        };
        let _turn = lock.lock().await;
        self.git.fetch(&cache, remote).await?;
        self.git.snapshot(&cache, into, pin).await?;
        Ok(())
    }

    /// Checks the target's `checkout` out in `run_dir/workspace`, on `branch` or detached.
    /// With `pin`, `checkout` names the branch that the workspace's `origin` holds at the base
    /// commit.
    pub async fn workspace(
        &self,
        run_dir: &Path,
        target: &TargetSpec,
        branch: Option<&str>,
        pin: bool,
    ) -> PortResult<PathBuf> {
        let origin = run_dir.join(ORIGIN);
        let pin = pin.then_some((target.checkout.as_str(), &target.base));
        self.copy_of(&target.repo, &target.remote, &origin, pin)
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

    /// Copies each mirror at its head into `run_dir/mirrors`, lists them in its catalogue,
    /// and leaves the whole directory read-only.
    pub async fn mirrors(&self, run_dir: &Path, mirrors: &[MirrorSpec]) -> PortResult<PathBuf> {
        let dir = run_dir.join(MIRRORS);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(PrepareError::Catalogue)?;
        let mut catalogue = Vec::with_capacity(mirrors.len());
        for mirror in mirrors {
            let into = tree::repo_dir(&dir, &mirror.repo)?;
            self.copy_of(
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

    /// Installs the tools of the workspace's mise configuration, with no more than the agent
    /// may do, and returns the environment mise gives them, the workspace's trust included:
    /// a run's home has no trust list, and mise's shims refuse a configuration not trusted.
    pub async fn mise(&self, workspace: &Path) -> PortResult<Env> {
        if !MISE_CONFIGS.iter().any(|c| workspace.join(c).exists()) {
            debug!(workspace = %workspace.display(), "no mise configuration");
            return Ok(Env::new());
        }
        // Trusts this workspace's configuration for these two commands alone, rather than
        // recording it in the trust list of the account fournil runs as.
        let trust = (
            "MISE_TRUSTED_CONFIG_PATHS".to_owned(),
            workspace.display().to_string(),
        );
        let mut env = BaseEnv::inherited();
        env.extend(self.base_env.isolation());
        env.push(trust.clone());
        env.push(("MISE_YES".to_owned(), "1".to_owned()));
        self.run_mise(workspace, &env, "install", &["install"])
            .await?;
        let json = self
            .run_mise(workspace, &env, "env", &["env", "--json"])
            .await?;
        let vars: BTreeMap<String, String> =
            serde_json::from_str(&json).map_err(PrepareError::MiseEnv)?;
        debug!(workspace = %workspace.display(), vars = vars.len(), "mise installed");
        Ok(vars.into_iter().chain([trust]).collect())
    }

    async fn run_mise(
        &self,
        workspace: &Path,
        env: &Env,
        step: &'static str,
        args: &[&str],
    ) -> PortResult<String> {
        let output = Command::new(&self.config.mise)
            .args(args)
            .env_clear()
            .envs(env.iter().cloned())
            .current_dir(workspace)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|source| PrepareError::Spawn {
                program: self.config.mise.clone(),
                source,
            })?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(PrepareError::Mise {
                step,
                output: crate::tail(&String::from_utf8_lossy(&output.stderr)),
            }
            .into())
        }
    }
}
