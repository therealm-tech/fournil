//! What the runners that start each engine in a container of its own share, whatever starts
//! the containers: their layout, the run's files copied in and out through their standard
//! streams, the engine driven through commands run in its container, and the tools container
//! its agent's commands run in.

pub mod archive;
pub mod exec;
pub mod paths;
pub mod place;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::time::Duration;

use domain::config::AllowedHosts;
use domain::ports::PortError;
use domain::ports::engine::Invocation;
use domain::run::RunDirs;
use domain::tools::Tooling;
use runner_local::Git;
use runner_local::host::{Layout, PrepareError, RunEnv};
use tracing::{debug, info};

use crate::archive::Source;
use crate::exec::{Exec, ExecError, LONG, QUICK, Shell};
pub use crate::place::{Cleanup, ContainerPlace, ContainerProcess};
use crate::place::{NO_INPUT, strings};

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
        shell: layout.tools.as_ref().map(|_| paths::RELAY.into()),
    }
}

/// The variables of a run's containers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Variables {
    /// The engine's, its credentials among them.
    pub engine: BTreeMap<String, String>,
    /// Those of the tools container, when the run has one: none of the run's credentials.
    pub tools: Option<BTreeMap<String, String>>,
}

/// The variables of the run's containers: in each, its home, then the runner's own; in the
/// engine's, then the invocation's, then its credentials.
fn variables(env: RunEnv, invocation: &Invocation, tools: Option<&Tooling>) -> Variables {
    let set = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let secrets = invocation.secret_env.iter();
    let engine = std::iter::once(set("HOME", paths::ENGINE_HOME))
        .chain(env.engine)
        .chain(invocation.env.iter().cloned())
        .chain(tools.map(|_| set(SOCKET, paths::SOCKET)))
        .chain(secrets.map(|(name, value)| (name.clone(), value.expose().to_owned())))
        .collect();
    let tools = tools.map(|tooling| {
        // What the image has bash read first is what gives the commands the repository's tools.
        let unprepared = (*tooling == Tooling::None).then(|| set("BASH_ENV", ""));
        std::iter::once(set("HOME", paths::HOME))
            .chain(unprepared)
            .chain(env.commands)
            .collect()
    });
    Variables { engine, tools }
}

/// The variable the relay takes its socket from, in the engine's container.
const SOCKET: &str = "FOURNIL_TOOLS_SOCKET";

/// The first command of the tools container.
#[must_use]
pub fn tools_command(deadline: Duration) -> Vec<String> {
    strings(&[
        paths::TOOLS_RELAY,
        "init",
        "--socket",
        paths::SOCKET,
        "--deadline",
        &deadline.as_secs().to_string(),
    ])
}

/// The first command of the engine's container, which the engine is started next to.
#[must_use]
pub fn engine_command(deadline: Duration) -> Vec<String> {
    strings(&[
        paths::RELAY,
        "hold",
        "--deadline",
        &deadline.as_secs().to_string(),
    ])
}

/// The most memory the engine's container gets next to a tools container, in bytes: the commands
/// take what the operator gives a run.
pub const ENGINE_MEMORY: u64 = 1 << 30;
/// The most CPU it gets there, in CPUs.
pub const ENGINE_CPUS: u16 = 1;

/// The containers of a run, where commands run as the agent.
#[derive(Clone)]
pub struct Shells<E> {
    pub engine: Shell<E>,
    /// The tools container, for a run whose agent runs commands.
    pub tools: Option<Shell<E>>,
}

#[derive(Debug, thiserror::Error)]
#[error("cannot prepare the run's container {container}: {source}")]
struct Unprepared {
    container: String,
    #[source]
    source: Box<dyn std::error::Error + Send + Sync>,
}

/// Readies the run laid out as `layout` in the containers `start` creates with the run's
/// variables: its files copied in, its tools prepared. What `start` returns takes the
/// containers down, as does dropping it, should this fail on the way.
///
/// # Errors
///
/// The layout cannot be packed, `start` fails, the files cannot be put in the containers, or the
/// tools cannot be prepared.
pub async fn prepare<E, C, S, F>(
    name: &str,
    git: &Git,
    layout: &Layout,
    invocation: Invocation,
    env: RunEnv,
    start: impl FnOnce(Variables) -> F,
) -> Result<ContainerPlace<E, C>, PrepareError>
where
    E: Exec,
    C: Cleanup,
    S: Into<PrepareError>,
    F: Future<Output = Result<(Shells<E>, C), S>>,
{
    let unprepared = |source: Box<dyn std::error::Error + Send + Sync>| {
        PrepareError::Host(PortError::Other(Box::new(Unprepared {
            container: name.to_owned(),
            source,
        })))
    };
    git.run(
        &layout.workspace,
        &["remote", "set-url", "origin", paths::ORIGIN],
    )
    .await
    .map_err(|e| unprepared(e.into()))?;
    let archive = layout.run_dir.join("upload.tar");
    let stdin = invocation.stdin.clone().unwrap_or_default();
    let size = pack(layout, stdin, &archive)
        .await
        .map_err(|e| unprepared(e.into()))?;
    let variables = variables(env, &invocation, layout.tools.as_ref());
    let (shells, cleanup) = start(variables).await.map_err(Into::into)?;
    upload(&shells.engine, &archive, size)
        .await
        .map_err(|e| unprepared(e.into()))?;
    let _ = tokio::fs::remove_file(&archive).await;
    if let Some(tools) = &shells.tools {
        let prepared = layout.tools != Some(Tooling::None);
        prepare_tools(&shells.engine, tools, prepared)
            .await
            .map_err(|error| match error {
                ExecError::Failed { .. }
                | ExecError::TooLarge { .. }
                | ExecError::TimedOut { .. } => PrepareError::ToolsUnavailable(error.to_string()),
                ExecError::Connect(_) | ExecError::Io(_) => unprepared(error.into()),
            })?;
    }
    info!(container = %name, tools = shells.tools.is_some(), "run containers ready");
    Ok(ContainerPlace::new(place::Ready {
        shells,
        cleanup,
        invocation,
        engine_state: layout.engine_state.clone(),
        origin: layout.origin.clone(),
        run_dir: layout.run_dir.clone(),
    }))
}

/// The image the run's commands run in: the repository's own, or `default`.
///
/// # Errors
///
/// The operator does not allow the registry of the repository's image.
pub fn tools_image(
    layout: &Layout,
    default: &str,
    hosts: &AllowedHosts,
) -> Result<String, PrepareError> {
    match &layout.tools {
        Some(Tooling::Image(image)) if image.is_from(hosts) => Ok(image.to_string()),
        Some(Tooling::Image(image)) => Err(PrepareError::ToolsUnavailable(format!(
            "the operator does not allow the registry {} of the tools image",
            image.registry()
        ))),
        _ => Ok(default.to_owned()),
    }
}

/// Runs the preparation of the tools image in the workspace, when `prepared`, then a first command the way the
/// engine will: an image that cannot run one would fail each of the agent's.
async fn prepare_tools(
    engine: &Shell<impl Exec>,
    tools: &Shell<impl Exec>,
    prepared: bool,
) -> Result<(), ExecError> {
    if prepared {
        let prepare = strings(&[paths::TOOLS_RELAY, "prepare", paths::WORKSPACE]);
        tools.run(prepare, NO_INPUT, None, LONG).await?;
    }
    let first = strings(&[paths::RELAY, "-c", "git --version"]);
    engine.run(first, NO_INPUT, None, QUICK).await?;
    debug!(container = tools.container(), "tools prepared");
    Ok(())
}

/// Writes the archive of what the run's containers start with into `into`: in the directory they
/// share, the ticket's repository, its workspace, the mirrors and a home; in the engine's own, its
/// state, a home and its input.
async fn pack(layout: &Layout, stdin: String, into: &Path) -> std::io::Result<u64> {
    let (layout, into) = (layout.clone(), into.to_owned());
    tokio::task::spawn_blocking(move || {
        let home = || layout.home.as_deref().map_or(Source::EmptyDir, Source::Dir);
        let mut entries = vec![
            (paths::ORIGIN, Source::Dir(&layout.origin)),
            (paths::WORKSPACE, Source::Dir(&layout.workspace)),
            (paths::HOME, home()),
            (paths::ENGINE_STATE, Source::Dir(&layout.engine_state)),
            (paths::ENGINE_HOME, home()),
            (paths::STDIN, Source::File(stdin.as_bytes())),
        ];
        if let Some(mirrors) = &layout.mirrors {
            entries.push((paths::MIRRORS, Source::Dir(mirrors)));
        }
        let entries: Vec<_> = entries
            .into_iter()
            .map(|(path, source)| (path.trim_start_matches('/'), source))
            .collect();
        archive::pack(&entries, &into)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Extracts the archive at `archive`, `size` bytes long, into the container's two directories.
async fn upload(shell: &Shell<impl Exec>, archive: &Path, size: u64) -> Result<(), ExecError> {
    let file = tokio::fs::File::open(archive).await?;
    let command = format!("head -c {size} | tar -x -f - -C /");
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
    use super::*;

    /// The variables of a run whose runner sets `env` on both sides.
    fn variables_of(env: Vec<(String, String)>, invocation: &Invocation) -> Variables {
        let env = RunEnv {
            engine: env.clone(),
            commands: env,
        };
        variables(env, invocation, Some(&Tooling::Default))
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

        let env = variables_of(env, &invocation).engine;

        assert_eq!(env["PI_OFFLINE"], "1");
        assert_eq!(env["HOME"], "/fournil-engine/home");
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

        let env = variables_of(env, &invocation).engine;

        assert_eq!(
            (
                env["ANTHROPIC_API_KEY"].as_str(),
                env["FOURNIL_BROKER_TOKEN"].as_str()
            ),
            ("sk-ant-run", "run-token")
        );
    }

    #[test]
    fn gives_the_tools_container_none_of_the_engine_s_variables() {
        let env = vec![("HTTPS_PROXY".to_owned(), "http://proxy".to_owned())];
        let invocation = invocation(
            vec![("PI_OFFLINE".to_owned(), "1".to_owned())],
            vec![(
                "FOURNIL_BROKER_TOKEN".to_owned(),
                domain::secret::Secret::new("run-token"),
            )],
        );

        let tools = variables_of(env, &invocation).tools.unwrap();

        let tools: Vec<_> = tools
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            tools,
            [("HOME", "/fournil/home"), ("HTTPS_PROXY", "http://proxy")]
        );
    }

    #[test]
    fn has_bash_read_nothing_first_without_tooling() {
        let invocation = invocation(Vec::new(), Vec::new());

        let tools = variables(RunEnv::default(), &invocation, Some(&Tooling::None)).tools;

        assert_eq!(tools.unwrap()["BASH_ENV"], "");
    }

    #[test]
    fn runs_the_commands_in_the_repository_s_image_from_an_allowed_registry_alone() {
        let image = format!("ghcr.io/acme/tools@sha256:{}", "0a".repeat(32));
        let tooling = Tooling::Image(domain::tools::ToolsImage::parse(&image).unwrap());
        let layout = |tooling| Layout {
            run: domain::run::RunId("r1".into()),
            run_dir: "/r1".into(),
            origin: "/r1/origin.git".into(),
            workspace: "/r1/workspace".into(),
            mirrors: None,
            engine_state: "/r1/engine".into(),
            home: None,
            tools: Some(tooling),
        };
        let hosts = AllowedHosts(vec!["ghcr.io".into()]);

        let own = tools_image(&layout(tooling.clone()), "default", &hosts);
        let refused = tools_image(&layout(tooling), "default", &AllowedHosts::default());
        let default = tools_image(&layout(Tooling::None), "default", &hosts);

        assert_eq!(own.unwrap(), image);
        assert!(matches!(refused, Err(PrepareError::ToolsUnavailable(_))));
        assert_eq!(default.unwrap(), "default");
    }

    #[test]
    fn gives_a_run_without_commands_no_tools_container() {
        let variables = variables(RunEnv::default(), &invocation(Vec::new(), Vec::new()), None);

        assert_eq!(variables.tools, None);
        assert!(!variables.engine.contains_key("FOURNIL_TOOLS_SOCKET"));
    }
}
