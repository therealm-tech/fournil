//! Git as the runner drives it, on the operator side: every command runs with an emptied
//! environment and without the user's or the system's git configuration, so no credential
//! helper, signing key or hook of the operator's account comes into play.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use domain::ports::PortError;
use domain::run::{CommitId, GitRemote};
use tokio::process::Command;
use tracing::debug;

use crate::env::BaseEnv;

/// Answers git's credential requests from two variables set on the fetch alone: the token is
/// neither in the command line, which other users can list, nor in a git configuration file.
const CREDENTIAL_HELPER: &str = "!f() { test \"$1\" = get && \
     printf 'username=%s\\npassword=%s\\n' \"$FOURNIL_GIT_USERNAME\" \"$FOURNIL_GIT_TOKEN\"; }; f";

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot start git: {0}")]
    Spawn(std::io::Error),
    #[error("git {args} failed: {stderr}")]
    Failed { args: String, stderr: String },
}

impl From<GitError> for PortError {
    fn from(error: GitError) -> Self {
        Self::Other(Box::new(error))
    }
}

#[derive(Debug, Clone)]
pub struct Git {
    program: PathBuf,
    env: BaseEnv,
}

impl Git {
    pub(crate) fn new(program: PathBuf, env: BaseEnv) -> Self {
        Self { program, env }
    }

    fn command(&self, dir: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .envs(self.env.git())
            .current_dir(dir)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn output(&self, mut command: Command, args: &[&str]) -> Result<String, GitError> {
        command.args(args);
        let output = command.output().await.map_err(GitError::Spawn)?;
        if output.status.success() {
            debug!(?args, "git succeeded");
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            debug!(?args, %stderr, "git failed");
            Err(GitError::Failed {
                args: args.join(" "),
                stderr,
            })
        }
    }

    /// Runs git with `args` in `dir`; returns its output, trimmed.
    ///
    /// # Errors
    ///
    /// git cannot start, or fails.
    pub async fn run(&self, dir: &Path, args: &[&str]) -> Result<String, GitError> {
        self.output(self.command(dir), args).await
    }

    /// Brings the bare repository at `cache` up to date with every branch and tag of `remote`.
    pub(crate) async fn fetch(&self, cache: &Path, remote: &GitRemote) -> Result<(), PortError> {
        if !cache.join("HEAD").exists() {
            tokio::fs::create_dir_all(cache)
                .await
                .map_err(|e| PortError::Other(e.into()))?;
            self.run(cache, &["init", "--quiet", "--bare"]).await?;
        }
        let mut command = self.command(cache);
        command
            .env("FOURNIL_GIT_USERNAME", &remote.username)
            .env("FOURNIL_GIT_TOKEN", remote.token.expose())
            .args(remote.credential_args(CREDENTIAL_HELPER))
            // A transfer that stalls fails after a minute, or it would keep its place among the
            // runs that start.
            .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=60"]);
        if let Some(protocols) = remote.allowed_protocols() {
            command.env("GIT_ALLOW_PROTOCOL", protocols);
        }
        let args = [
            "fetch",
            "--quiet",
            "--prune",
            "--prune-tags",
            "--force",
            &remote.url,
            "+refs/heads/*:refs/heads/*",
            "+refs/tags/*:refs/tags/*",
        ];
        debug!(url = %remote.url, cache = %cache.display(), "fetching");
        self.output(command, &args)
            .await
            .map_err(|e| PortError::Transient(Box::new(e)))?;
        Ok(())
    }

    /// A bare copy of `cache` at `into`, its branch `branch` at `commit` and its `HEAD` on it.
    /// The copy holds only what the cache's branches and tags reach: `--no-local` sends it
    /// through git's own transport instead of hard-linking the whole object store, which
    /// keeps what a force-push or a deleted branch left in the cache.
    pub(crate) async fn snapshot(
        &self,
        cache: &Path,
        into: &Path,
        pin: Option<(&str, &CommitId)>,
    ) -> Result<(), GitError> {
        let parent = into.parent().unwrap_or(into);
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(GitError::Spawn)?;
        self.run(
            parent,
            &[
                "clone",
                "--quiet",
                "--bare",
                "--no-local",
                &cache.display().to_string(),
                &into.display().to_string(),
            ],
        )
        .await?;
        if let Some((branch, commit)) = pin {
            let reference = format!("refs/heads/{branch}");
            self.run(into, &["update-ref", &reference, &commit.0])
                .await?;
            self.run(into, &["symbolic-ref", "HEAD", &reference])
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn head(&self, dir: &Path) -> Result<CommitId, GitError> {
        self.run(dir, &["rev-parse", "HEAD"]).await.map(CommitId)
    }

    pub(crate) async fn is_ancestor(&self, dir: &Path, ancestor: &CommitId, of: &CommitId) -> bool {
        self.run(dir, &["merge-base", "--is-ancestor", &ancestor.0, &of.0])
            .await
            .is_ok()
    }

    /// Writes to `into` the bundle of the commits between `base` and `tip`, as branch `branch`.
    pub(crate) async fn bundle(
        &self,
        dir: &Path,
        branch: &str,
        base: &CommitId,
        tip: &CommitId,
        into: &Path,
    ) -> Result<(), GitError> {
        let reference = format!("refs/heads/{branch}");
        self.run(dir, &["update-ref", &reference, &tip.0]).await?;
        self.run(
            dir,
            &[
                "bundle",
                "create",
                "--quiet",
                &into.display().to_string(),
                &reference,
                &format!("^{}", base.0),
            ],
        )
        .await?;
        Ok(())
    }
}
