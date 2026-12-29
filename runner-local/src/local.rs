//! The host that runs each engine as a child process of fournil, in the run's directory on the
//! operator side. It is not a sandbox: the agent runs as fournil's user.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::ports::engine::Invocation;
use domain::ports::{PortError, PortResult};
use domain::run::{CommitId, RunDirs, RunId};
use domain::tools::Tooling;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio::process::{Child, Command};
use tracing::{debug, warn};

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
/// The shell of the agent's commands, among them.
const SHELL: &str = "bash";
const PREPARE: &str = include_str!("../../tools-image/fournil-prepare");
const COMMANDS_ENV: &str = include_str!("../../tools-image/env.bash");
/// How long the preparation may take.
const PREPARE_LIMIT: Duration = Duration::from_mins(30);

/// Child processes of fournil.
#[derive(Debug, Clone, Default)]
pub struct Processes;

impl Processes {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

/// The processes of a preparation, killed with it.
struct Group(Option<Pid>);

impl Group {
    fn of(child: &Child) -> Self {
        let id = child.id().and_then(|id| i32::try_from(id).ok());
        Self(id.map(Pid::from_raw))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            // ESRCH: nothing is left of it.
            let _ = killpg(group, Signal::SIGKILL);
        }
    }
}

/// The end of the file at `path`, however long it is.
async fn end_of(path: &Path) -> std::io::Result<String> {
    let mut file = tokio::fs::File::open(path).await?;
    let length = file.metadata().await?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(8 * 1024)))
        .await?;
    let mut end = Vec::new();
    file.take(8 * 1024).read_to_end(&mut end).await?;
    Ok(crate::tail(&String::from_utf8_lossy(&end)))
}

/// Whether the run's commands get the tools its repository declares.
fn prepares(layout: &Layout) -> bool {
    matches!(&layout.tools, Some(Tooling::Default | Tooling::Image(_)))
}

/// `value` as one word of a shell.
fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Prepares the repository's tools in the run's workspace, with no more than the agent may do:
/// `env` and none of the engine's variables. Writes the shell of its commands, which alone has the
/// repository's variables: an engine started by a bash script would get them from `BASH_ENV`.
///
/// mise gets the directories of fournil's account, for the run's home is its own, and the
/// workspace's trust, in the scripts alone: the engine runs with none of them.
async fn tools(layout: &Layout, env: Env) -> Result<(), PrepareError> {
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
        .map(|(name, value)| format!("export {name}={}\n", quoted(value)))
        .collect();
    let exports = exports.concat();
    let (prepare, commands) = (dir.join("fournil-prepare"), dir.join("env.bash"));
    let shell = dir.join(SHELL);
    let launcher = format!(
        "#!/bin/sh\nBASH_ENV={} exec bash \"$@\"\n",
        quoted(&commands.display().to_string())
    );
    let written = async {
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(&prepare, PREPARE).await?;
        tokio::fs::write(&commands, format!("{exports}{COMMANDS_ENV}")).await?;
        tokio::fs::write(&shell, launcher).await?;
        tokio::fs::set_permissions(&shell, Permissions::from_mode(0o755)).await
    };
    written.await.map_err(|e| PortError::Other(e.into()))?;
    let failed = |reason: String| PrepareError::ToolsUnavailable(reason);
    let log = dir.join("prepare.log");
    let output = std::fs::File::create(&log).map_err(|e| PortError::Other(e.into()))?;
    let errors = output.try_clone().map_err(|e| PortError::Other(e.into()))?;
    let mut child = Command::new("bash")
        .arg(&prepare)
        .env_clear()
        .envs(env)
        .envs(mise)
        .current_dir(&layout.workspace)
        .stdin(std::process::Stdio::null())
        .stdout(output)
        .stderr(errors)
        .process_group(0)
        .spawn()
        .map_err(|error| failed(format!("cannot run bash: {error}")))?;
    // Dropped on every way out, a run cancelled meanwhile included.
    let _group = Group::of(&child);
    let status = tokio::time::timeout(PREPARE_LIMIT, child.wait())
        .await
        .map_err(|_| failed(format!("fournil-prepare took more than {PREPARE_LIMIT:?}")))?
        .map_err(|error| failed(error.to_string()))?;
    if !status.success() {
        return Err(failed(format!(
            "fournil-prepare failed ({status}): {}",
            end_of(&log).await.unwrap_or_default()
        )));
    }
    debug!(run = %layout.run, "tools prepared");
    Ok(())
}

impl Host for Processes {
    type Place = Directory;

    fn dirs(&self, layout: &Layout) -> RunDirs {
        RunDirs {
            shell: prepares(layout).then(|| layout.run_dir.join(TOOLS).join(SHELL)),
            ..layout.dirs()
        }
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
        if let Some(Tooling::Image(image)) = &layout.tools {
            warn!(run = %layout.run, %image, "no container to run the repository's tools image in: \
                  its commands run with the tools of the host");
        }
        if prepares(layout) {
            tools(layout, own(env.commands)).await?;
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
