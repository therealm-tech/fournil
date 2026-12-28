//! The publisher's own clone of a repository, driven through the `git` CLI.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Output;

use domain::ports::{PortError, PortResult};
use domain::run::{CommitId, GitRemote};
use tokio::process::Command;
use tracing::debug;

#[derive(Debug, thiserror::Error)]
#[error("git {command} failed: {stderr}")]
pub struct GitError {
    command: String,
    stderr: String,
}

fn failed(args: &[&OsStr], output: &Output) -> PortError {
    let command = args
        .iter()
        .map(|a| a.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    PortError::Other(Box::new(GitError {
        command,
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    }))
}

/// What a rebase left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rebased {
    Clean(CommitId),
    Conflict(Vec<String>),
}

/// The helper hands git the remote's credential from the environment of the one command that
/// needs it: the token never lands in a git configuration file or on a command line.
const CREDENTIAL_HELPER: &str = "!f() { test \"$1\" = get || exit 0; \
    echo \"username=$FOURNIL_GIT_USERNAME\"; echo \"password=$FOURNIL_GIT_PASSWORD\"; }; f";

/// A branch's `.gitmodules` can ask git to leave the submodules it moves out of a diff.
const ALL_SUBMODULES: &str = "--ignore-submodules=none";

pub struct Clone {
    dir: PathBuf,
}

impl Clone {
    /// Opens the clone at `dir`, created empty when missing: everything it holds is fetched.
    pub async fn open(dir: &Path) -> PortResult<Self> {
        let clone = Self {
            dir: dir.to_owned(),
        };
        if !dir.join(".git").is_dir() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| PortError::Other(Box::new(e)))?;
            clone.git(["init", "--quiet"]).await?;
        }
        Ok(clone)
    }

    fn command(&self, remote: Option<&GitRemote>) -> Command {
        let mut command = Command::new("git");
        // The clone must behave the same on every operator's machine: no personal
        // configuration (signing, hooks, aliases) and no prompt that would hang a tick.
        command
            .current_dir(&self.dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("LANG", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_COMMITTER_NAME", "fournil")
            .env("GIT_COMMITTER_EMAIL", "fournil@localhost")
            .args(["-c", "core.hooksPath=/dev/null"])
            // What a repository holds never leads git out of the clone, nor to a program.
            .args(["-c", "core.symlinks=false", "-c", "core.fsmonitor=false"])
            // A transfer that stalls fails after a minute. A TLS handshake that does takes the
            // five minutes of curl, which git has no setting for.
            .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=60"])
            .kill_on_drop(true);
        if let Some(remote) = remote {
            command
                .env("FOURNIL_GIT_USERNAME", &remote.username)
                .env("FOURNIL_GIT_PASSWORD", remote.token.expose())
                .args(remote.credential_args(CREDENTIAL_HELPER));
            if let Some(protocols) = remote.allowed_protocols() {
                command.env("GIT_ALLOW_PROTOCOL", protocols);
            }
        }
        command
    }

    async fn output<I, S>(&self, args: I, remote: Option<&GitRemote>) -> PortResult<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<_> = args.into_iter().collect();
        let args: Vec<&OsStr> = args.iter().map(AsRef::as_ref).collect();
        debug!(dir = %self.dir.display(), ?args, "git");
        self.command(remote)
            .args(&args)
            .output()
            .await
            .map_err(|e| PortError::Other(Box::new(e)))
            .and_then(|output| {
                if output.status.success() {
                    Ok(output)
                } else {
                    Err(failed(&args, &output))
                }
            })
    }

    async fn git<I, S>(&self, args: I) -> PortResult<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let output = self.output(args, None).await?;
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// Whether git exits with 0, for the commands that answer a question by their status.
    async fn succeeds<I, S>(&self, args: I) -> PortResult<bool>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let status = self
            .command(None)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map_err(|e| PortError::Other(Box::new(e)))?;
        Ok(status.success())
    }

    /// Fetches `branch` of the remote into `refs/remotes/origin/<branch>` and returns its head,
    /// or `None` when the remote has no such branch.
    pub async fn fetch_branch(
        &self,
        remote: &GitRemote,
        branch: &str,
    ) -> PortResult<Option<CommitId>> {
        let local = format!("refs/remotes/origin/{branch}");
        let refspec = format!("+refs/heads/{branch}:{local}");
        // In full: a bare name also matches the branches it ends, such as `someone/<branch>`.
        let head = format!("refs/heads/{branch}");
        let listed = self
            .output(
                ["ls-remote", remote.url.as_str(), head.as_str()],
                Some(remote),
            )
            .await
            .map_err(transient)?;
        if listed.stdout.is_empty() {
            return Ok(None);
        }
        self.output(
            [
                "fetch",
                "--quiet",
                "--no-tags",
                remote.url.as_str(),
                refspec.as_str(),
            ],
            Some(remote),
        )
        .await
        .map_err(transient)?;
        self.resolve(&local).await.map(Some)
    }

    /// Checks the bundle at `path` and fetches its `branch` into `into`. A bundle carries
    /// commits only: fetching it runs nothing it holds.
    pub async fn fetch_bundle(
        &self,
        path: &Path,
        branch: &str,
        into: &str,
    ) -> PortResult<CommitId> {
        self.git([
            OsStr::new("bundle"),
            OsStr::new("verify"),
            OsStr::new("--quiet"),
            path.as_os_str(),
        ])
        .await?;
        let refspec = format!("+refs/heads/{branch}:{into}");
        self.git([
            OsStr::new("-c"),
            OsStr::new("transfer.fsckObjects=true"),
            OsStr::new("fetch"),
            OsStr::new("--quiet"),
            OsStr::new("--no-tags"),
            path.as_os_str(),
            OsStr::new(&refspec),
        ])
        .await?;
        self.resolve(into).await
    }

    pub async fn resolve(&self, rev: &str) -> PortResult<CommitId> {
        let commit = format!("{rev}^{{commit}}");
        self.git(["rev-parse", "--verify", "--quiet", commit.as_str()])
            .await
            .map(CommitId)
    }

    pub async fn is_ancestor(&self, ancestor: &CommitId, of: &CommitId) -> PortResult<bool> {
        self.succeeds(["merge-base", "--is-ancestor", &ancestor.0, &of.0])
            .await
    }

    pub async fn merge_base(&self, a: &CommitId, b: &CommitId) -> PortResult<CommitId> {
        self.git(["merge-base", &a.0, &b.0]).await.map(CommitId)
    }

    /// Replays the commits of `tip` after `upstream` onto `onto`. Committer dates follow the
    /// author dates, so replaying the same commits onto the same base gives the same commits.
    pub async fn rebase(
        &self,
        upstream: &CommitId,
        onto: &CommitId,
        tip: &CommitId,
    ) -> PortResult<Rebased> {
        if self.dir.join(".git/rebase-merge").exists() {
            self.git(["rebase", "--abort"]).await?;
        }
        self.git(["checkout", "--quiet", "--force", "--detach", &tip.0])
            .await?;
        let rebased = self
            .git([
                "rebase",
                "--quiet",
                "--committer-date-is-author-date",
                "--onto",
                &onto.0,
                &upstream.0,
            ])
            .await;
        if rebased.is_ok() {
            return self.resolve("HEAD").await.map(Rebased::Clean);
        }
        let files = self.names(["--diff-filter=U"]).await?;
        self.git(["rebase", "--abort"]).await?;
        Ok(Rebased::Conflict(files))
    }

    /// Pushes `commit` to the remote's `branch` in place of `replaced`, the head this command
    /// read, `None` for no branch: fournil owns its branches, but a push that comes while a command
    /// works, a person's or another publisher's, is not overwritten.
    pub async fn push(
        &self,
        remote: &GitRemote,
        commit: &CommitId,
        branch: &str,
        replaced: Option<&CommitId>,
    ) -> PortResult<()> {
        let expected = replaced.map_or("", |head| head.0.as_str());
        let lease = format!("--force-with-lease=refs/heads/{branch}:{expected}");
        let refspec = format!("{}:refs/heads/{branch}", commit.0);
        self.output(
            [
                "push",
                "--quiet",
                lease.as_str(),
                remote.url.as_str(),
                refspec.as_str(),
            ],
            Some(remote),
        )
        .await
        .map_err(transient)?;
        Ok(())
    }

    /// The files the change from `base` to `tip` touches.
    pub async fn changed_files(&self, base: &CommitId, tip: &CommitId) -> PortResult<Vec<String>> {
        self.names(["--no-renames", &base.0, &tip.0]).await
    }

    /// The names `git diff` gives with `args`, as they are: between NULs, git quotes none.
    async fn names<'a>(&self, args: impl IntoIterator<Item = &'a str>) -> PortResult<Vec<String>> {
        let args = ["diff", ALL_SUBMODULES, "--name-only", "-z"]
            .into_iter()
            .chain(args);
        let output = self.output(args, None).await?;
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect())
    }

    /// Reads no attribute but those of the empty tree, whose name depends on the repository's
    /// hash: a branch's `.gitattributes` can mark the files it changes as binary.
    pub async fn diff(&self, base: &CommitId, tip: &CommitId) -> PortResult<String> {
        let empty = self.git(["hash-object", "-t", "tree", "/dev/null"]).await?;
        self.git([
            &format!("--attr-source={empty}"),
            "diff",
            ALL_SUBMODULES,
            "--no-renames",
            &base.0,
            &tip.0,
        ])
        .await
    }
}

/// A remote that failed to answer is worth another try on the next tick.
fn transient(error: PortError) -> PortError {
    match error {
        PortError::Other(e) => PortError::Transient(e),
        other => other,
    }
}
