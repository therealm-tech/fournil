//! `fournil mcp`: the MCP server through which a person's own agent opens tickets. It holds an API
//! token and no forge credential: Fournil's API checks each ticket and opens it.

mod api;

use std::path::PathBuf;

use domain::secret::Secret;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{Json, ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use api::AddressError;
use api::{Api, NewTicket};

const SKILL: &str = include_str!("../../skills/fournil-tickets/SKILL.md");

#[derive(Debug, clap::Args)]
pub struct Args {
    /// The address people reach the web UI at
    #[arg(long, env = "FOURNIL_MCP_URL")]
    pub url: String,

    /// The file that holds the API token, one that creates tickets
    #[arg(long, env = "FOURNIL_MCP_TOKEN_FILE")]
    pub token_file: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("cannot read the API token in {path}")]
    Token {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0} holds no API token")]
    NoToken(PathBuf),
    #[error(transparent)]
    Address(#[from] AddressError),
    #[error("the MCP client did not initialize the session")]
    Initialize(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("the MCP session ended abnormally")]
    Session(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// The skill without its front matter, sent to every client as the server's instructions.
fn instructions() -> &'static str {
    SKILL
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map_or(SKILL, |(_, body)| body.trim_start())
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateTicketParams {
    /// The `id` of the repository the ticket belongs to, from `list_projects`: its change lands
    /// there, in one pull request.
    repository: String,
    /// The outcome, imperative and short, on one line.
    title: String,
    /// Why the change is needed, its context and its constraints, in Markdown.
    description: String,
    /// Facts a test or a command can check once the change is done, one per entry.
    acceptance_criteria: Vec<String>,
    /// The tickets that must merge before this one starts, each as `create_ticket` returned its
    /// `id`: `<repository id>#<issue number>`.
    #[serde(default)]
    depends_on: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct ProjectList {
    projects: Vec<ProjectView>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct ProjectView {
    name: String,
    repositories: Vec<RepositoryView>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct RepositoryView {
    id: String,
    url: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct CreatedTicket {
    /// What another ticket's `depends_on` takes.
    id: String,
    /// The issue's web page, to give to the user.
    url: String,
}

/// It opens issues and nothing else: a maintainer starts a ticket by labelling it
/// `fournil::ready`.
#[derive(Debug, Clone)]
struct TicketServer {
    api: Api,
}

#[tool_router]
impl TicketServer {
    #[tool(
        description = "The repositories Fournil manages, grouped by project. A ticket goes to one of them, and depends only on tickets of repositories that share a project with it.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_projects(&self) -> Result<Json<ProjectList>, String> {
        let (projects, repositories) = self.api.projects().await.map_err(|e| e.to_string())?;
        let projects = projects
            .into_iter()
            .map(|project| ProjectView {
                repositories: repositories
                    .iter()
                    .filter(|r| r.project_ids.contains(&project.id))
                    .map(|r| RepositoryView {
                        id: r.id.clone(),
                        url: r.url.clone(),
                    })
                    .collect(),
                name: project.name,
            })
            .collect();
        Ok(Json(ProjectList { projects }))
    }

    #[tool(
        description = "Opens an issue in a repository Fournil manages, with its acceptance criteria and its dependencies. Whoever reads the repository reads it. Follow the server's instructions on writing tickets.",
        annotations(destructive_hint = false, idempotent_hint = false)
    )]
    async fn create_ticket(
        &self,
        Parameters(params): Parameters<CreateTicketParams>,
    ) -> Result<Json<CreatedTicket>, String> {
        let ticket = NewTicket {
            repository_id: params.repository,
            title: params.title,
            description: params.description,
            acceptance_criteria: params.acceptance_criteria,
            depends_on: params.depends_on,
        };
        let created = self.api.create(&ticket).await.map_err(|e| e.to_string())?;
        tracing::info!(ticket = created.id, "ticket opened");
        Ok(Json(CreatedTicket {
            id: created.id,
            url: created.url,
        }))
    }
}

// `tool_handler` generates an `async fn list_tools` that awaits nothing.
#[allow(clippy::unused_async_trait_impl)]
#[tool_handler]
impl ServerHandler for TicketServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("fournil", env!("CARGO_PKG_VERSION")))
            .with_instructions(instructions())
    }
}

fn server(args: &Args) -> Result<TicketServer, ServeError> {
    let read = std::fs::read_to_string(&args.token_file);
    let token = read.map_err(|source| ServeError::Token {
        path: args.token_file.clone(),
        source,
    })?;
    let token = token.trim();
    if token.is_empty() {
        return Err(ServeError::NoToken(args.token_file.clone()));
    }
    Ok(TicketServer {
        api: Api::new(&args.url, Secret::new(token))?,
    })
}

/// Serves on stdin and stdout until the client closes the session. Nothing else may write to
/// stdout meanwhile.
///
/// # Errors
///
/// A token or an address it cannot use, a client that never initializes the session, or a session
/// that fails.
pub async fn serve(args: &Args) -> Result<(), ServeError> {
    let running = server(args)?
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|e| ServeError::Initialize(e.into()))?;
    tracing::info!("MCP session started");
    let reason = running
        .waiting()
        .await
        .map_err(|e| ServeError::Session(e.into()))?;
    tracing::info!(?reason, "MCP session ended");
    Ok(())
}

#[cfg(test)]
mod tests;
