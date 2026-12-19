//! What the runners that start each engine in a container of its own share, whatever starts
//! the container: the run image's layout, the run's files copied in and out through the
//! container's standard streams, and the engine driven through commands run in it.

pub mod archive;
pub mod exec;
pub mod paths;
pub mod place;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::time::Duration;

use domain::ports::engine::Invocation;
use domain::run::RunDirs;
use runner_local::host::{self, Layout};
use runner_local::{Env, Git};
use tracing::{debug, info};

use crate::archive::Source;
use crate::exec::{Exec, ExecError, LONG, QUICK, Shell};
pub use crate::place::{Cleanup, ContainerPlace, ContainerProcess};

/// The run's directories as the engine sees them in its container.
#[must_use]
pub fn dirs(layout: &Layout) -> RunDirs {
    RunDirs {
        workspace: paths::WORKSPACE.into(),
        engine_state: paths::ENGINE_STATE.into(),
        mirrors: layout
            .mirrors
            .as_ref()
            .map_or_else(Default::default, |_| paths::MIRRORS.into()),
    }
}

/// The variables of the run's container: its home, then `env`, then the invocation's own,
/// then its credentials.
#[must_use]
pub fn run_env(env: Env, invocation: &Invocation) -> BTreeMap<String, String> {
    std::iter::once(("HOME".to_owned(), paths::HOME.to_owned()))
        .chain(env)
        .chain(invocation.env.iter().cloned())
        .chain(
            invocation
                .secret_env
                .iter()
                .map(|(name, value)| (name.clone(), value.expose().to_owned())),
        )
        .collect()
}

#[derive(Debug, thiserror::Error)]
#[error("cannot prepare the run's container {container}: {source}")]
pub struct PrepareError {
    pub container: String,
    #[source]
    pub source: Box<dyn std::error::Error + Send + Sync>,
}

/// Readies the run laid out as `layout` in a container `start` creates with the run's
/// variables: its files copied in, its tools installed. What `start` returns takes the
/// container down, as does dropping it, should this fail on the way.
///
/// # Errors
///
/// The layout cannot be packed, `start` fails, or the files or tools cannot be put in the
/// container.
pub async fn prepare<E, C, S, F>(
    name: &str,
    git: &Git,
    layout: &Layout,
    invocation: Invocation,
    env: Env,
    start: impl FnOnce(BTreeMap<String, String>) -> F,
) -> Result<ContainerPlace<E, C>, PrepareError>
where
    E: Exec,
    C: Cleanup,
    S: std::error::Error + Send + Sync + 'static,
    F: Future<Output = Result<(Shell<E>, C), S>>,
{
    let prepare = |source: Box<dyn std::error::Error + Send + Sync>| PrepareError {
        container: name.to_owned(),
        source,
    };
    git.run(
        &layout.workspace,
        &["remote", "set-url", "origin", paths::ORIGIN],
    )
    .await
    .map_err(|e| prepare(e.into()))?;
    let archive = layout.run_dir.join("upload.tar");
    let stdin = invocation.stdin.clone().unwrap_or_default();
    let size = pack(layout, stdin, &archive)
        .await
        .map_err(|e| prepare(e.into()))?;
    let env = run_env(env, &invocation);
    let names: Vec<String> = env.keys().cloned().collect();
    let (shell, cleanup) = start(env).await.map_err(|e| prepare(e.into()))?;
    upload(&shell, &archive, size)
        .await
        .map_err(|e| prepare(e.into()))?;
    let _ = tokio::fs::remove_file(&archive).await;
    let tools = if installs_tools(layout) {
        place::mise(&shell, &names)
            .await
            .map_err(|e| prepare(e.into()))?
    } else {
        Vec::new()
    };
    info!(container = %name, "run container ready");
    Ok(ContainerPlace::new(place::Ready {
        shell,
        cleanup,
        invocation,
        tools,
        engine_state: layout.engine_state.clone(),
        origin: layout.origin.clone(),
        run_dir: layout.run_dir.clone(),
    }))
}

/// Writes the archive of what the run's container starts with into `into`: the ticket's
/// repository, its workspace, the mirrors, the engine's state, the home and the engine's input.
async fn pack(layout: &Layout, stdin: String, into: &Path) -> std::io::Result<u64> {
    let (layout, into) = (layout.clone(), into.to_owned());
    tokio::task::spawn_blocking(move || {
        let mut entries = vec![
            ("origin.git", Source::Dir(&layout.origin)),
            ("workspace", Source::Dir(&layout.workspace)),
            ("engine", Source::Dir(&layout.engine_state)),
            (
                "home",
                layout.home.as_deref().map_or(Source::EmptyDir, Source::Dir),
            ),
            ("stdin", Source::File(stdin.as_bytes())),
        ];
        if let Some(mirrors) = &layout.mirrors {
            entries.push(("mirrors", Source::Dir(mirrors)));
        }
        archive::pack(&entries, &into)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Extracts the archive at `archive`, `size` bytes long, into the container's run directory.
async fn upload(shell: &Shell<impl Exec>, archive: &Path, size: u64) -> Result<(), ExecError> {
    let file = tokio::fs::File::open(archive).await?;
    let command = format!("head -c {size} | tar -x -f - -C {}", paths::ROOT);
    shell
        .run(
            vec!["sh".to_owned(), "-c".to_owned(), command],
            Some((file, size)),
            None,
            LONG,
        )
        .await?;
    debug!(size, "run files uploaded");
    Ok(())
}

/// Prints each `<host> <port>` pair of its arguments that it can open a TCP connection to
/// within three seconds, trying them all at once.
const PROBE: &str = r#"while [ "$#" -gt 1 ]; do
  if [ -n "$1" ]; then
    timeout 3 bash -c 'exec 3<>"/dev/tcp/$0/$1" && echo "$0:$1"' "$1" "$2" 2>/dev/null &
  fi
  shift 2
done
wait"#;
/// Whether mise installs the workspace's tools in the container of the run laid out as
/// `layout`, and gives the engine their environment.
fn installs_tools(layout: &Layout) -> bool {
    layout.tools && host::has_mise_config(&layout.workspace)
}

/// How long a new run container may take to be isolated.
const ISOLATION_WAIT: Duration = Duration::from_secs(30);

/// Waits until the container of `shell` reaches none of `targets`, each a host and a port,
/// nor any `prelude` adds to the arguments of the probe in the container; returns those it
/// still reaches after a while. A network policy may apply to a new container some time after
/// it starts.
///
/// # Errors
///
/// The container cannot be reached.
pub async fn unreached(
    shell: &Shell<impl Exec>,
    prelude: &str,
    targets: &[(String, String)],
) -> Result<Result<(), String>, ExecError> {
    let mut command = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        format!("{prelude}\n{PROBE}"),
        "sh".to_owned(),
    ];
    for (host, port) in targets {
        command.extend([host.clone(), port.clone()]);
    }
    let since = tokio::time::Instant::now();
    loop {
        let reached = shell
            .run(command.clone(), place::NO_INPUT, None, QUICK)
            .await?;
        let reached = String::from_utf8_lossy(&reached).trim().replace('\n', ", ");
        if reached.is_empty() {
            debug!(container = shell.container(), waited = ?since.elapsed(), "run container isolated");
            return Ok(Ok(()));
        }
        if since.elapsed() > ISOLATION_WAIT {
            return Ok(Err(reached));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use domain::run::RunId;

    use super::*;

    /// A run laid out in `dir`, whose workspace's `mise.toml` sets a variable.
    fn layout_with_mise_env(dir: &Path, tools: bool) -> Layout {
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join("mise.toml"),
            "[env]\nNODE_OPTIONS = \"--require ./x.js\"\n",
        )
        .unwrap();
        Layout {
            run: RunId("r1".into()),
            run_dir: dir.to_owned(),
            origin: dir.join("origin.git"),
            workspace,
            mirrors: None,
            engine_state: dir.join("engine"),
            home: None,
            tools,
        }
    }

    #[test]
    fn runs_no_mise_in_the_container_of_a_run_without_tools() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout_with_mise_env(dir.path(), false);

        let installs = installs_tools(&layout);

        assert!(!installs);
    }

    #[test]
    fn runs_mise_in_the_container_of_a_run_with_tools() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout_with_mise_env(dir.path(), true);

        let installs = installs_tools(&layout);

        assert!(installs);
    }

    fn invocation(
        env: Vec<(String, String)>,
        secret_env: Vec<(String, domain::secret::Secret)>,
    ) -> Invocation {
        Invocation {
            program: "pi".into(),
            args: Vec::new(),
            env,
            secret_env,
            stdin: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn puts_the_invocation_s_variables_over_the_runner_s() {
        let env = vec![("PI_OFFLINE".to_owned(), "0".to_owned())];
        let invocation = invocation(vec![("PI_OFFLINE".to_owned(), "1".to_owned())], Vec::new());

        let env = run_env(env, &invocation);

        assert_eq!(env["PI_OFFLINE"], "1");
        assert_eq!(env["HOME"], "/fournil/home");
    }

    #[test]
    fn puts_the_run_s_credentials_over_every_other_variable() {
        let env = vec![("ANTHROPIC_API_KEY".to_owned(), "passed".to_owned())];
        let invocation = invocation(
            Vec::new(),
            vec![
                (
                    "ANTHROPIC_API_KEY".to_owned(),
                    domain::secret::Secret::new("sk-ant-run"),
                ),
                (
                    "FOURNIL_BROKER_TOKEN".to_owned(),
                    domain::secret::Secret::new("run-token"),
                ),
            ],
        );

        let env = run_env(env, &invocation);

        assert_eq!(
            (
                env["ANTHROPIC_API_KEY"].as_str(),
                env["FOURNIL_BROKER_TOKEN"].as_str()
            ),
            ("sk-ant-run", "run-token")
        );
    }
}
