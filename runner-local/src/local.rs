//! The host that runs each engine as a child process of fournil, in the run's directory on the
//! operator side. It is not a sandbox: the agent runs as fournil's user.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use domain::config::GitIdentity;
use domain::ports::engine::Invocation;
use domain::ports::{PortError, PortResult};
use domain::run::{CommitId, RunDirs, RunId};
use tokio::process::Command;
use tracing::debug;

use crate::env::{self, BaseEnv, Env};
use crate::git::Git;
use crate::host::{self, BundleError, Host, Layout, Place};
use crate::process::EngineProcess;
use crate::tree;

/// The run's home, where the agent's commands find their dotfiles: never those of the account
/// fournil runs as.
const HOME: &str = "home";

#[derive(Debug, thiserror::Error)]
pub enum MiseError {
    #[error("cannot run {program}: {source}")]
    Spawn {
        program: PathBuf,
        source: std::io::Error,
    },
    #[error("mise {step} failed: {output}")]
    Failed { step: &'static str, output: String },
    #[error("unreadable `mise env --json`: {0}")]
    Env(serde_json::Error),
}

impl From<MiseError> for PortError {
    fn from(error: MiseError) -> Self {
        Self::Other(Box::new(error))
    }
}

/// Child processes of fournil.
#[derive(Debug, Clone)]
pub struct Processes {
    mise: PathBuf,
    base_env: BaseEnv,
}

impl Processes {
    /// Processes with the tools `mise` installs, whose commits are from `identity`.
    #[must_use]
    pub fn new(mise: PathBuf, identity: GitIdentity) -> Self {
        Self {
            mise,
            base_env: BaseEnv::new(identity),
        }
    }

    /// Installs the tools of the workspace's mise configuration, with no more than the agent
    /// may do, and returns the environment mise gives them, the workspace's trust included:
    /// a run's home has no trust list, and mise's shims refuse a configuration not trusted.
    async fn mise(&self, workspace: &Path) -> PortResult<Env> {
        if !host::has_mise_config(workspace) {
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
        let vars: BTreeMap<String, String> = serde_json::from_str(&json).map_err(MiseError::Env)?;
        debug!(workspace = %workspace.display(), vars = vars.len(), "mise installed");
        Ok(vars.into_iter().chain([trust]).collect())
    }

    async fn run_mise(
        &self,
        workspace: &Path,
        env: &Env,
        step: &'static str,
        args: &[&str],
    ) -> Result<String, MiseError> {
        let output = Command::new(&self.mise)
            .args(args)
            .env_clear()
            .envs(env.iter().cloned())
            .current_dir(workspace)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|source| MiseError::Spawn {
                program: self.mise.clone(),
                source,
            })?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(MiseError::Failed {
                step,
                output: crate::tail(&String::from_utf8_lossy(&output.stderr)),
            })
        }
    }
}

impl Host for Processes {
    type Place = Directory;

    fn dirs(&self, layout: &Layout) -> RunDirs {
        layout.dirs()
    }

    /// The engine's environment, in a home of the run's own, mise giving the repository's
    /// tools when the layout asks for them, `env` and then the invocation's own over everything
    /// else.
    async fn prepare(
        &self,
        _git: &Git,
        layout: &Layout,
        invocation: Invocation,
        env: Env,
    ) -> PortResult<Directory> {
        let home = layout.run_dir.join(HOME);
        tree::seed_home(layout.home.as_deref(), &home)
            .await
            .map_err(|e| PortError::Other(e.into()))?;
        let mut all = BaseEnv::inherited();
        if layout.tools {
            let mise_env = self.mise(&layout.workspace).await?;
            all.extend(env::mise_dirs());
            all.extend(mise_env);
        } else {
            debug!(run = %layout.run, "no mise for this role");
        }
        all.push(("HOME".to_owned(), home.display().to_string()));
        all.extend(env);
        all.extend(invocation.env.iter().cloned());
        Ok(Directory {
            invocation,
            env: all,
            workspace: layout.workspace.clone(),
            engine_state: layout.engine_state.clone(),
        })
    }

    /// None: a place is a run's directory, which the next runner of this one's root removes.
    fn places(&self) -> impl Future<Output = PortResult<Vec<RunId>>> + Send {
        std::future::ready(Ok(Vec::new()))
    }

    fn discard(&self, _: &RunId) -> impl Future<Output = PortResult<()>> + Send {
        std::future::ready(Ok(()))
    }
}

/// A run's directory on the operator side.
pub struct Directory {
    invocation: Invocation,
    env: Env,
    workspace: PathBuf,
    engine_state: PathBuf,
}

impl Place for Directory {
    type Process = EngineProcess;

    async fn spawn(&self) -> std::io::Result<EngineProcess> {
        EngineProcess::spawn(
            self.invocation.clone(),
            self.env.clone(),
            &self.workspace,
            &self.engine_state,
        )
        .await
    }

    async fn bundle(
        &self,
        git: &Git,
        branch: &str,
        base: &CommitId,
        into: &Path,
    ) -> Result<CommitId, BundleError> {
        let tip = git.head(&self.workspace).await?;
        host::bundle_commits(git, &self.workspace, branch, base, &tip, into).await?;
        Ok(tip)
    }

    async fn close(self) {}
}
