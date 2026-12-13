//! MCP server through which the user's own agent creates tickets in the repositories fournil
//! manages, in the format the `fournil-tickets` skill describes.

use std::sync::Arc;

use domain::config::{OperatorConfig, ProjectConfig};
use domain::ports::PortError;
use domain::ports::forge::Tickets;
use domain::repo::{ForgeDirectory, RepoRef};
use domain::ticket::{DependencyStatus, DraftError, IssueNumber, TicketDraft, TicketId};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{Json, ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const SKILL: &str = include_str!("../../skills/fournil-tickets/SKILL.md");

/// The skill without its front matter, sent to every client as the server's instructions.
fn instructions() -> &'static str {
    SKILL
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map_or(SKILL, |(_, body)| body.trim_start())
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RepositoryParams {
    /// The forge's name, as `list_projects` gives it.
    forge: String,
    /// The repository's path on its forge, as `list_projects` gives it.
    path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TicketRef {
    forge: String,
    path: String,
    issue: u64,
}

impl From<&TicketRef> for TicketId {
    fn from(t: &TicketRef) -> Self {
        Self {
            repo: RepoRef::new(&t.forge, &t.path),
            issue: IssueNumber(t.issue),
        }
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateTicketParams {
    /// The forge of the repository the ticket belongs to.
    forge: String,
    /// The repository the ticket belongs to: its change lands there, in one pull request.
    path: String,
    /// The outcome, imperative and short.
    title: String,
    /// Why the change is needed, its context and its constraints, in markdown.
    description: String,
    /// Facts a test or a command can check once the change is done, one per entry.
    acceptance_criteria: Vec<String>,
    /// The exact title of an open milestone of the repository: the version that ships it.
    milestone: String,
    /// Tickets of the same project that must be merged before this one starts.
    #[serde(default)]
    depends_on: Vec<TicketRef>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ProjectList {
    projects: Vec<ProjectView>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ProjectView {
    name: String,
    repositories: Vec<RepositoryView>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct RepositoryView {
    forge: String,
    path: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct MilestoneList {
    /// The open milestones; fournil works on the lowest version first.
    milestones: Vec<MilestoneView>,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct MilestoneView {
    title: String,
    open_issues: u32,
    closed_issues: u32,
}

#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
struct CreatedTicket {
    forge: String,
    path: String,
    issue: u64,
    /// The issue's web page, to give to the user.
    url: Option<String>,
}

/// Why a call is refused, worded for the agent to correct it.
#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error("{0} is not a repository fournil manages: call `list_projects`")]
    NotManaged(RepoRef),
    #[error(transparent)]
    Draft(#[from] DraftError),
    #[error(
        "{dependency} is outside the project `{project}`: a ticket depends only on tickets of its own project"
    )]
    OutsideProject {
        dependency: TicketId,
        project: String,
    },
    #[error("{repo} has no open milestone `{milestone}`; {}", open_milestones(.open))]
    NoSuchMilestone {
        repo: RepoRef,
        milestone: String,
        open: Vec<String>,
    },
    #[error("{0} does not exist")]
    NoSuchDependency(TicketId),
    #[error("{0} is closed without a merge, so it can never satisfy a dependency")]
    ClosedDependency(TicketId),
    #[error("the forge failed: {0}")]
    Forge(#[from] PortError),
}

fn open_milestones(open: &[String]) -> String {
    if open.is_empty() {
        "it has none: ask the user to create one".to_owned()
    } else {
        format!("its open milestones are: {}", open.join(", "))
    }
}

/// The MCP server of `fournil mcp`. It creates issues and nothing else: a maintainer starts a
/// ticket by labelling it `fournil::ready`.
#[derive(Clone)]
pub struct TicketServer<T> {
    tickets: Arc<T>,
    projects: Arc<[ProjectConfig]>,
    forges: ForgeDirectory,
}

#[tool_router]
impl<T: Tickets + 'static> TicketServer<T> {
    /// A server creating tickets through `tickets` in the projects of `config`.
    pub fn new(tickets: T, config: &OperatorConfig) -> Self {
        Self {
            tickets: Arc::new(tickets),
            projects: config.projects.clone().into(),
            forges: config.forge_directory(),
        }
    }

    #[tool(
        description = "The repositories fournil manages, grouped by project. A ticket goes to one of them, and depends only on tickets of its own project.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_projects(&self) -> Json<ProjectList> {
        tracing::debug!("listing projects");
        Json(ProjectList {
            projects: self
                .projects
                .iter()
                .map(|p| ProjectView {
                    name: p.name.clone(),
                    repositories: p
                        .repositories
                        .iter()
                        .map(|r| RepositoryView {
                            forge: r.forge.0.clone(),
                            path: r.path.clone(),
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    #[tool(
        description = "The open milestones of a repository fournil manages. A milestone's title is the version it releases.",
        annotations(read_only_hint = true)
    )]
    async fn list_milestones(
        &self,
        Parameters(params): Parameters<RepositoryParams>,
    ) -> Result<Json<MilestoneList>, String> {
        let repo = RepoRef::new(&params.forge, &params.path);
        tracing::debug!(%repo, "listing milestones");
        self.open_milestones(&repo)
            .await
            .map(|milestones| Json(MilestoneList { milestones }))
            .map_err(|refusal| refused(&refusal))
    }

    #[tool(
        description = "Opens an issue in a repository fournil manages, with its acceptance criteria, its milestone and a `Depends-on:` line for its dependencies. Follow the server's instructions on writing tickets.",
        annotations(destructive_hint = false, idempotent_hint = false)
    )]
    async fn create_ticket(
        &self,
        Parameters(params): Parameters<CreateTicketParams>,
    ) -> Result<Json<CreatedTicket>, String> {
        let repo = RepoRef::new(&params.forge, &params.path);
        tracing::debug!(%repo, title = %params.title, "creating a ticket");
        let draft = TicketDraft {
            repo,
            title: params.title,
            description: params.description,
            acceptance_criteria: params.acceptance_criteria,
            milestone: params.milestone,
            depends_on: params.depends_on.iter().map(TicketId::from).collect(),
        };
        let ticket = self.create(&draft).await.map_err(|r| refused(&r))?;
        tracing::info!(%ticket, "ticket created");
        Ok(Json(CreatedTicket {
            url: self.forges.issue_url(&ticket),
            forge: ticket.repo.forge.0,
            path: ticket.repo.path,
            issue: ticket.issue.0,
        }))
    }
}

fn refused(refusal: &Refusal) -> String {
    tracing::debug!(%refusal, "call refused");
    refusal.to_string()
}

impl<T: Tickets> TicketServer<T> {
    fn project_of(&self, repo: &RepoRef) -> Result<&ProjectConfig, Refusal> {
        self.projects
            .iter()
            .find(|p| p.manages(repo))
            .ok_or_else(|| Refusal::NotManaged(repo.clone()))
    }

    async fn open_milestones(&self, repo: &RepoRef) -> Result<Vec<MilestoneView>, Refusal> {
        self.project_of(repo)?;
        let milestones = self.tickets.milestones(repo).await?;
        Ok(milestones
            .into_iter()
            .filter(|m| m.open)
            .map(|m| MilestoneView {
                title: m.title,
                open_issues: m.open_issues,
                closed_issues: m.closed_issues,
            })
            .collect())
    }

    async fn create(&self, draft: &TicketDraft) -> Result<TicketId, Refusal> {
        let project = self.project_of(&draft.repo)?;
        draft.validate()?;
        if let Some(outside) = draft.depends_on.iter().find(|d| !project.manages(&d.repo)) {
            return Err(Refusal::OutsideProject {
                dependency: outside.clone(),
                project: project.name.clone(),
            });
        }
        draft.body(&self.forges)?;
        self.check_milestone(draft).await?;
        for dependency in &draft.depends_on {
            self.check_dependency(dependency).await?;
        }
        Ok(self.tickets.create(draft).await?)
    }

    async fn check_milestone(&self, draft: &TicketDraft) -> Result<(), Refusal> {
        let open = self.open_milestones(&draft.repo).await?;
        if open.iter().any(|m| m.title == draft.milestone.trim()) {
            return Ok(());
        }
        Err(Refusal::NoSuchMilestone {
            repo: draft.repo.clone(),
            milestone: draft.milestone.clone(),
            open: open.into_iter().map(|m| m.title).collect(),
        })
    }

    async fn check_dependency(&self, dependency: &TicketId) -> Result<(), Refusal> {
        match self.tickets.dependency(dependency).await {
            Ok(DependencyStatus::Open | DependencyStatus::Merged) => Ok(()),
            Ok(DependencyStatus::Closed | DependencyStatus::NotPlanned) => {
                Err(Refusal::ClosedDependency(dependency.clone()))
            }
            Err(PortError::NotFound(_)) => Err(Refusal::NoSuchDependency(dependency.clone())),
            Err(error) => Err(error.into()),
        }
    }
}

// `tool_handler` generates an `async fn list_tools` that awaits nothing.
#[allow(clippy::unused_async_trait_impl)]
#[tool_handler]
impl<T: Tickets + 'static> ServerHandler for TicketServer<T> {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("fournil", env!("CARGO_PKG_VERSION")))
            .with_instructions(instructions())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("the MCP client did not initialize the session")]
    Initialize(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("the MCP session ended abnormally")]
    Session(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// Serves `server` on stdin and stdout until the client closes the session. Nothing else may
/// write to stdout meanwhile.
///
/// # Errors
///
/// The client never initializes the session, or the session task fails.
pub async fn serve_stdio<T: Tickets + 'static>(server: TicketServer<T>) -> Result<(), ServeError> {
    let running = server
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
