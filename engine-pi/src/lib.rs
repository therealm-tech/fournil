//! Engine running pi in JSON mode.

mod binary;
mod catalogue;
mod prompt;
mod stream;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use domain::outcome::Role;
use domain::ports::broker::BrokerAccess;
use domain::ports::engine::{Engine, Invocation};
use domain::run::{LeasedModel, Model, ModelApi, Prices, RunDirs, RunId, RunSpec, SessionId};
use domain::secret::Secret;

pub use binary::BinaryError;
pub use catalogue::{CatalogueError, ListedModel, provider_models};
pub use stream::PiReader;

/// pi's own calls to pi.dev, its version check and model catalogue refresh: a run prices its
/// messages with the catalogue of the pinned pi.
const OFFLINE: &str = "PI_OFFLINE";
/// pi keeps the compiled code of its modules under `/tmp`, where its agent's file tools write.
const NO_COMPILE_CACHE: &str = "NODE_DISABLE_COMPILE_CACHE";
/// The MCP servers of the run, in its agent directory: the broker, or none.
const MCP_CONFIG: &str = "mcp.json";
/// The name the broker's MCP server goes by, which prefixes its tools.
const BROKER_SERVER: &str = "fournil";
/// The run's broker token, which `mcp.json` reads from the environment so that it never lands
/// on disk.
const BROKER_TOKEN: &str = "FOURNIL_BROKER_TOKEN";
/// The models of the run, in its agent directory: its provider, reached through fournil's model
/// gateway.
const MODELS_CONFIG: &str = "models.json";
/// pi's settings for the run, in its agent directory.
const SETTINGS: &str = "settings.json";
/// pi's stored credentials. Before each request it reads them again, prefers them to its
/// environment and runs one that starts with `!` as a command: the agent would have pi run
/// anything next to the run's tokens if it could write this file.
const AUTH: &str = "auth.json";
/// The provider pi knows a workspace's OpenAI-compatible endpoint by.
const ENDPOINT_PROVIDER: &str = "fournil-endpoint";
/// The run's gateway token for an endpoint, which `models.json` reads from the environment so
/// that it never lands on disk.
const ENDPOINT_KEY: &str = "FOURNIL_MODEL_API_KEY";
const ANTHROPIC: &str = "anthropic";
const ANTHROPIC_API_KEY: &str = "ANTHROPIC_API_KEY";
/// pi reads a Claude subscription's token from there, and speaks to Anthropic as a
/// subscription does when it holds `sk-ant-oat`, as the gateway's token for one does.
const ANTHROPIC_OAUTH_TOKEN: &str = "ANTHROPIC_OAUTH_TOKEN";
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
/// What keeps the branch an author works on from running code in its pi: `.pi/` holds extensions,
/// MCP servers pi starts, and settings that go over fournil's, the shell of its commands
/// included. The broker's MCP server needs pi's built-in extension, and the repository's context
/// files load without its trust.
const NO_BRANCH_CODE: [&str; 4] = ["--no-approve", "--no-extensions", "-e", "builtin:mcp"];
/// The repository's skills, which pi loads without its trust only when it is given their path.
const SKILLS: &str = ".agents/skills";
/// Where pi keeps the run's session in the agent directory, as `<time>_<session>.jsonl`. It is
/// always given to pi, which reads a branch's `sessionDir` even when told not to trust it.
const SESSION_DIR: &str = "sessions/run";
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

/// The run's provider, reached through the gateway: Anthropic's own, or the workspace's
/// OpenAI-compatible endpoint, its token read from the environment.
fn models_config(model: &LeasedModel) -> String {
    let provider = match model.api {
        // pi turns Anthropic's message threads on for Anthropic's own URL only; the gateway
        // forwards the request as it is, threads included.
        ModelApi::Anthropic | ModelApi::ClaudeSubscription => (
            ANTHROPIC,
            serde_json::json!({
                "baseUrl": model.gateway.base_url,
                "compat": {"supportsMessageThreads": true},
            }),
        ),
        ModelApi::Openai => {
            let mut entry = serde_json::json!({ "id": model.id.0 });
            if let Some(prices) = &model.prices {
                entry["cost"] = serde_json::json!({
                    "input": prices.rates.input,
                    "output": prices.rates.output,
                    "cacheRead": prices.rates.cache_read,
                    "cacheWrite": prices.rates.cache_write,
                });
            }
            (
                ENDPOINT_PROVIDER,
                serde_json::json!({
                    "baseUrl": model.gateway.base_url,
                    "api": "openai-completions",
                    "apiKey": format!("${{{ENDPOINT_KEY}}}"),
                    "models": [entry],
                }),
            )
        }
    };
    serde_json::json!({ "providers": { provider.0: provider.1 } }).to_string()
}

/// The model as pi names it, `provider/id`.
fn pi_model(model: &LeasedModel) -> Model {
    let provider = match model.api {
        ModelApi::Anthropic | ModelApi::ClaudeSubscription => ANTHROPIC,
        ModelApi::Openai => ENDPOINT_PROVIDER,
    };
    Model(format!("{provider}/{}", model.id.0))
}

/// The variable that hands pi the run's gateway token, where it reads its provider's key.
fn model_credential(model: &LeasedModel) -> (String, Secret) {
    let name = match model.api {
        ModelApi::Anthropic => ANTHROPIC_API_KEY,
        ModelApi::ClaudeSubscription => ANTHROPIC_OAUTH_TOKEN,
        ModelApi::Openai => ENDPOINT_KEY,
    };
    (name.to_owned(), model.gateway.token.clone())
}

#[derive(Debug, Clone)]
pub struct Pi {
    program: PathBuf,
    /// The prices of each model with one, by `provider/id`.
    prices: Arc<HashMap<String, Prices>>,
}

impl Pi {
    /// pi, knowing no model's price.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            prices: Arc::default(),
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
            prices: Arc::default(),
        })
    }

    /// pi, knowing the prices of the models it reaches with the variables of `env` alone, its
    /// credentials and its `PATH`.
    ///
    /// # Errors
    ///
    /// pi does not start, or answers no list of models.
    pub fn with_prices(self, env: &[(String, String)]) -> Result<Self, CatalogueError> {
        let prices = catalogue::priced_models(&self.program, env)?;
        Ok(Self {
            prices: Arc::new(prices),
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

    /// The prices pi's catalogue gives the Anthropic model `id`, whatever thinking level
    /// follows its name.
    #[must_use]
    pub fn prices(&self, id: &Model) -> Option<Prices> {
        let name = format!("{ANTHROPIC}/{}", id.0);
        self.prices
            .get(&name)
            .or_else(|| self.prices.get(thinking_level(&name).0))
            .cloned()
    }

    /// The files of a run on `model`: its MCP servers, its models, no credential, and the shell of its commands
    /// when it is not pi's own.
    fn files(
        model: &LeasedModel,
        broker: Option<&BrokerAccess>,
        shell: Option<&Path>,
    ) -> Vec<(PathBuf, String)> {
        let settings = shell.map(|shell| {
            let settings = serde_json::json!({ "shellPath": shell });
            (PathBuf::from(SETTINGS), settings.to_string())
        });
        [
            (PathBuf::from(MCP_CONFIG), mcp_config(broker)),
            (PathBuf::from(MODELS_CONFIG), models_config(model)),
            (PathBuf::from(AUTH), "{}".to_owned()),
        ]
        .into_iter()
        .chain(settings)
        .collect()
    }

    /// The options every run gets: JSON mode, the model, the run's own agent directory and
    /// session, the role's tools, outcome and instructions, and what it may load.
    fn common_args(
        role: Role,
        model: &LeasedModel,
        dirs: &RunDirs,
        run: &RunId,
        system: String,
    ) -> Vec<String> {
        let mut args = vec![
            "--mode".to_owned(),
            "json".to_owned(),
            "--model".to_owned(),
            pi_model(model).0,
            "--agent-dir".to_owned(),
            dirs.engine_state.display().to_string(),
            "--session-id".to_owned(),
            run.0.clone(),
            "--session-dir".to_owned(),
            dirs.engine_state.join(SESSION_DIR).display().to_string(),
            "--tools".to_owned(),
            prompt::tools(role).to_owned(),
            "--append-system-prompt".to_owned(),
            system,
        ];
        match role {
            Role::SpecCheck | Role::Reviewer => args.extend(ISOLATED.map(str::to_owned)),
            Role::Author => {
                args.extend(NO_BRANCH_CODE.map(str::to_owned));
                let skills = dirs.workspace.join(SKILLS).display().to_string();
                args.extend(["--skill".to_owned(), skills]);
            }
        }
        args
    }
}

impl Engine for Pi {
    type Reader = PiReader;

    fn invocation(&self, spec: &RunSpec, dirs: &RunDirs) -> Invocation {
        let broker = spec.broker.as_ref();
        let mut args = Self::common_args(
            spec.role,
            &spec.model,
            dirs,
            &spec.run,
            prompt::system(spec.role, broker.is_some()),
        );
        // pi finds a session by id among those of the working directory only, and each run
        // has a directory of its own: `--fork` carries the session over to this one.
        if let Some(SessionId(session)) = &spec.resume {
            args.extend(["--fork".to_owned(), session.clone()]);
            if thinking_level(&spec.model.id.0).1.is_none() {
                args.extend(["--thinking".to_owned(), DEFAULT_THINKING.to_owned()]);
            }
        }
        let mut secret_env = vec![model_credential(&spec.model)];
        if let Some(broker) = broker {
            secret_env.push((BROKER_TOKEN.to_owned(), broker.token.clone()));
        }
        Invocation {
            program: self.program.clone(),
            args,
            env: [OFFLINE, NO_COMPILE_CACHE]
                .map(|name| (name.to_owned(), "1".to_owned()))
                .into(),
            secret_env,
            stdin: Some(prompt::message(spec, &dirs.mirrors)),
            files: Self::files(&spec.model, broker, dirs.shell.as_deref()),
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
        plain
            && path.parent() == Some(Path::new(SESSION_DIR))
            && path
                .file_name()
                .and_then(|f| f.to_str())
                .is_some_and(|f| f.ends_with(&format!("_{id}.jsonl")))
    }

    fn reader(&self, role: Role) -> PiReader {
        PiReader::new(role)
    }
}

#[cfg(test)]
mod tests;
