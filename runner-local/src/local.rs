//! The host that runs each engine as a child process of fournil, in the run's directory on the
//! operator side. It is not a sandbox: the agent runs as fournil's user.

use std::path::{Path, PathBuf};

use domain::ports::engine::Invocation;
use domain::ports::{PortError, PortResult};
use domain::run::{CommitId, RunDirs, RunId};
use tokio::process::Command;
use tracing::debug;

use crate::env::{self, BaseEnv, Env};
use crate::git::Git;
use crate::host::{self, BundleError, Host, Layout, Place, PrepareError, RunEnv};
use crate::process::EngineProcess;
use crate::tree;

/// The run's home, where the agent's commands find their dotfiles: never those of the account
/// fournil runs as.
const HOME: &str = "home";

/// Where the scripts that give the agent's commands the repository's tools are, in the run's
/// directory: those of the default tools image.
const TOOLS: &str = "tools";
const PREPARE: &str = include_str!("../../tools-image/fournil-prepare");
const COMMANDS_ENV: &str = include_str!("../../tools-image/env.bash");

/// Child processes of fournil.
#[derive(Debug, Clone, Default)]
pub struct Processes;

impl Processes {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

/// `value` as one word of a shell.
fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Prepares the repository's tools in the run's workspace, with no more than the agent may do:
/// `env` and none of the engine's variables. Returns the file its commands' bash reads first.
///
/// mise gets the directories of fournil's account, for the run's home is its own, and the
/// workspace's trust, in the scripts alone: the engine runs with none of them.
async fn tools(layout: &Layout, env: Env) -> Result<PathBuf, PrepareError> {
    let dir = layout.run_dir.join(TOOLS);
    let mise: Env = env::mise_dirs()
        .into_iter()
        .chain([
            (
                "MISE_TRUSTED_CONFIG_PATHS".to_owned(),
                layout.workspace.display().to_string(),
            ),
            ("MISE_YES".to_owned(), "1".to_owned()),
        ])
        .collect();
    let exports: Vec<_> = mise
        .iter()
        .map(|(name, value)| {
            format!(
                "export {name}={}
",
                quoted(value)
            )
        })
        .collect();
    let exports = exports.concat();
    let (prepare, commands) = (dir.join("fournil-prepare"), dir.join("env.bash"));
    let written = async {
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(&prepare, PREPARE).await?;
        tokio::fs::write(&commands, format!("{exports}{COMMANDS_ENV}")).await
    };
    written.await.map_err(|e| PortError::Other(e.into()))?;
    let prepared = Command::new("bash")
        .arg(&prepare)
        .env_clear()
        .envs(env)
        .envs(mise)
        .current_dir(&layout.workspace)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| PrepareError::ToolsUnavailable(format!("cannot run bash: {error}")))?;
    if !prepared.status.success() {
        return Err(PrepareError::ToolsUnavailable(format!(
            "fournil-prepare failed ({}): {}",
            prepared.status,
            crate::tail(&String::from_utf8_lossy(&prepared.stderr))
        )));
    }
    debug!(run = %layout.run, "tools prepared");
    Ok(commands)
}

impl Host for Processes {
    type Place = Directory;

    fn dirs(&self, layout: &Layout) -> RunDirs {
        layout.dirs()
    }

    /// The engine's environment, in a home of the run's own, `env` and then the invocation's own
    /// over everything else. The agent's commands are the engine's children: they get its
    /// variables, and the repository's tools when the layout asks for them.
    async fn prepare(
        &self,
        _git: &Git,
        layout: &Layout,
        invocation: Invocation,
        env: RunEnv,
    ) -> Result<Directory, PrepareError> {
        let home = layout.run_dir.join(HOME);
        tree::seed_home(layout.home.as_deref(), &home)
            .await
            .map_err(|e| PortError::Other(e.into()))?;
        let own = |env: Env| {
            let mut all = BaseEnv::inherited();
            all.push(("HOME".to_owned(), home.display().to_string()));
            all.extend(env);
            all
        };
        let mut all = own(env.engine);
        if layout.tools {
            let commands = tools(layout, own(env.commands)).await?;
            all.push(("BASH_ENV".to_owned(), commands.display().to_string()));
        }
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
