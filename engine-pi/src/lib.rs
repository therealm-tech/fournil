//! Engine running pi in JSON mode.

mod binary;
mod catalogue;
mod prompt;
mod stream;

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use domain::outcome::Role;
use domain::ports::broker::BrokerAccess;
use domain::ports::engine::{Engine, Invocation};
use domain::run::{Model, ReleaseSpec, RunDirs, RunId, RunSpec, SessionId};

pub use binary::BinaryError;
pub use catalogue::{CatalogueError, ListedModel, provider_models};
pub use stream::PiReader;

/// pi's own calls to pi.dev, its version check and model catalogue refresh: a run prices its
/// messages with the catalogue of the pinned pi.
const OFFLINE: &str = "PI_OFFLINE";
/// The MCP servers of the run, in its agent directory: the broker, or none.
const MCP_CONFIG: &str = "mcp.json";
/// The name the broker's MCP server goes by, which prefixes its tools.
const BROKER_SERVER: &str = "fournil";
/// The run's broker token, which `mcp.json` reads from the environment so that it never lands
/// in the artifact store.
const BROKER_TOKEN: &str = "FOURNIL_BROKER_TOKEN";
/// What keeps the reviewer and the spec check from loading anything the branch they read
/// declares: its `AGENTS.md` and `CLAUDE.md`, its skills, its extensions and MCP servers, and
/// every other trust-gated file under `.pi/`.
const ISOLATED: [&str; 5] = [
    "--no-context-files",
    "--no-skills",
    "--no-extensions",
    "--no-mcp",
    "--no-approve",
];
/// The author and the releaser follow the repository's own instructions, those it gates
/// behind project trust included.
const TRUSTED: &str = "--approve";
/// Where pi keeps its sessions in the agent directory, one directory per working directory:
/// `sessions/<workspace>/<time>_<session>.jsonl`.
const SESSIONS: &str = "sessions";
/// The thinking levels pi reads after a model's name, as in `anthropic/claude-opus-5-5:high`.
const THINKING: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
/// pi's thinking level for a model whose name sets none, as a run that starts a session gets it.
/// A run that resumes one is given it explicitly: pi would take the level the session last set,
/// which its agent could have written.
const DEFAULT_THINKING: &str = "medium";

/// A model's name without the thinking level that may follow it, and that level.
fn thinking_level(name: &str) -> (&str, Option<&str>) {
    match name.rsplit_once(':') {
        Some((base, level)) if THINKING.contains(&level) => (base, Some(level)),
        _ => (name, None),
    }
}

/// The broker's MCP server, its tools declared to the model like the built-in ones.
fn mcp_config(broker: Option<&BrokerAccess>) -> String {
    let servers = broker.map_or_else(
        || serde_json::json!({}),
        |broker| {
            serde_json::json!({
                BROKER_SERVER: {
                    "url": broker.url,
                    "headers": {"Authorization": format!("Bearer ${{{BROKER_TOKEN}}}")},
                    "exposure": "direct",
                },
            })
        },
    );
    serde_json::json!({ "mcpServers": servers }).to_string()
}

#[derive(Debug, Clone)]
pub struct Pi {
    program: PathBuf,
    /// The `provider/id` of each model with a price.
    priced: Arc<HashSet<String>>,
}

impl Pi {
    /// pi, knowing no model's price.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            priced: Arc::default(),
        }
    }

    /// pi, at the absolute path of `runner.local.pi.program`, which must start with an empty home.
    ///
    /// # Errors
    ///
    /// The binary is not on the `PATH`, cannot be run, or fails to start.
    pub fn start(program: &Path) -> Result<Self, BinaryError> {
        let program = binary::resolve(program)?;
        binary::check(&program)?;
        Ok(Self {
            program,
            priced: Arc::default(),
        })
    }

    /// pi, knowing the prices of the models it reaches with the variables of `env` alone, its
    /// credentials and its `PATH`.
    ///
    /// # Errors
    ///
    /// pi does not start, or answers no list of models.
    pub fn with_prices(self, env: &[(String, String)]) -> Result<Self, CatalogueError> {
        let priced = catalogue::priced_models(&self.program, env)?;
        Ok(Self {
            priced: Arc::new(priced),
            ..self
        })
    }

    /// The same pi, its prices kept, that each run launches as `program`: where its binary is
    /// in the place the runs run, a run pod's image for one.
    #[must_use]
    pub fn launched_as(self, program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            ..self
        }
    }

    /// The options every run gets: JSON mode, the model, the run's own agent directory and
    /// session, the role's tools, outcome and instructions, and what it may load.
    fn common_args(
        role: Role,
        model: &Model,
        engine_state: &Path,
        run: &RunId,
        system: String,
    ) -> Vec<String> {
        let mut args = vec![
            "--mode".to_owned(),
            "json".to_owned(),
            "--model".to_owned(),
            model.0.clone(),
            "--agent-dir".to_owned(),
            engine_state.display().to_string(),
            "--session-id".to_owned(),
            run.0.clone(),
            "--tools".to_owned(),
            prompt::tools(role).to_owned(),
            "--append-system-prompt".to_owned(),
            system,
        ];
        match role {
            Role::SpecCheck | Role::Reviewer => args.extend(ISOLATED.map(str::to_owned)),
            Role::Author | Role::Releaser => args.push(TRUSTED.to_owned()),
        }
        args
    }
}

impl Engine for Pi {
    type Reader = PiReader;

    fn invocation(
        &self,
        spec: &RunSpec,
        dirs: &RunDirs,
        broker: Option<&BrokerAccess>,
    ) -> Invocation {
        let mut args = Self::common_args(
            spec.role,
            &spec.model,
            &dirs.engine_state,
            &spec.run,
            prompt::system(spec.role, broker.is_some()),
        );
        // pi finds a session by id among those of the working directory only, and each run
        // has a directory of its own: `--fork` carries the session over to this one.
        if let Some(SessionId(session)) = &spec.resume {
            args.extend(["--fork".to_owned(), session.clone()]);
            if thinking_level(&spec.model.0).1.is_none() {
                args.extend(["--thinking".to_owned(), DEFAULT_THINKING.to_owned()]);
            }
        }
        let mut env = vec![(OFFLINE.to_owned(), "1".to_owned())];
        if let Some(broker) = broker {
            env.push((BROKER_TOKEN.to_owned(), broker.token.expose().to_owned()));
        }
        Invocation {
            program: self.program.clone(),
            args,
            env,
            stdin: Some(prompt::message(spec, &dirs.mirrors, broker)),
            files: vec![(PathBuf::from(MCP_CONFIG), mcp_config(broker))],
        }
    }

    fn release_invocation(&self, spec: &ReleaseSpec, engine_state: &Path) -> Invocation {
        let role = Role::Releaser;
        Invocation {
            program: self.program.clone(),
            args: Self::common_args(
                role,
                &spec.model,
                engine_state,
                &spec.run,
                prompt::system(role, false),
            ),
            env: vec![(OFFLINE.to_owned(), "1".to_owned())],
            stdin: Some(prompt::release_message(spec)),
            files: vec![(PathBuf::from(MCP_CONFIG), mcp_config(None))],
        }
    }

    /// A session is one file: the conversation pi replays to the model. What pi would also
    /// restore from it, the model, the tools and the thinking level, the invocation sets. A
    /// session id that could name a path matches none: `--fork` would read a session from
    /// anywhere.
    fn holds_session(&self, path: &Path, session: &SessionId) -> bool {
        let id = session.0.as_str();
        let plain = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        let components: Vec<_> = path.components().collect();
        plain
            && matches!(
                components.as_slice(),
                [Component::Normal(sessions), Component::Normal(_), Component::Normal(file)]
                    if *sessions == SESSIONS
                        && file.to_str().is_some_and(|f| f.ends_with(&format!("_{id}.jsonl")))
            )
    }

    /// A model has a price when pi's catalogue gives it one, whatever thinking level follows
    /// its name.
    fn priced(&self, model: &Model) -> bool {
        self.priced.contains(&model.0) || self.priced.contains(thinking_level(&model.0).0)
    }

    fn reader(&self, role: Role, model: &Model) -> PiReader {
        PiReader::new(role, self.priced(model))
    }
}

#[cfg(test)]
mod tests;
