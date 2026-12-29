use std::collections::BTreeSet;
use std::num::NonZeroU32;

use aide::axum::ApiRouter;
use aide::axum::routing::{get_with, put_with};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use domain::config::AllowedHosts;
use domain::repo::{ForgeKind, RepoRef};
use domain::repository::{RepositorySettings, Usage, is_glob};
use domain::tools::{Tooling, ToolsImage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::projects::ProjectError;
use store_postgres::workspaces::WorkspaceRole;
use uuid::Uuid;
use validator::{Validate, ValidationError};

use super::shared::{Page, PageQuery, body};
use super::{SCHEME_SESSION, TAG_REPOSITORIES, from_ui, problem, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::{Attached, View, parse_repository_id, repository_id};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum UsageResponse {
    /// Fournil works on its tickets. One workspace at a time manages a repository.
    Managed,
    /// The agents read it, and nothing is ever written to it.
    Context,
}

impl From<Usage> for UsageResponse {
    fn from(usage: Usage) -> Self {
        match usage {
            Usage::Managed => Self::Managed,
            Usage::Context => Self::Context,
        }
    }
}

impl From<UsageResponse> for Usage {
    fn from(usage: UsageResponse) -> Self {
        match usage {
            UsageResponse::Managed => Self::Managed,
            UsageResponse::Context => Self::Context,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ForgeKindResponse {
    Github,
    Gitlab,
}

impl From<ForgeKind> for ForgeKindResponse {
    fn from(kind: ForgeKind) -> Self {
        match kind {
            ForgeKind::Github => Self::Github,
            ForgeKind::Gitlab => Self::Gitlab,
        }
    }
}

/// A repository of the workspace.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryResponse {
    /// Opaque; percent-encode it as one path segment.
    pub id: String,
    /// The forge's address: `github.com`, or a GitLab instance's.
    pub forge_id: String,
    pub forge_kind: ForgeKindResponse,
    /// `owner/name` on GitHub, `group/subgroup/project` on GitLab.
    pub path: String,
    pub url: String,
    /// The projects it is in, or was in when it was detached.
    pub project_ids: Vec<String>,
    pub usage: UsageResponse,
    /// The forge connection it is reached through; absent once it is detached.
    pub connection_id: Option<String>,
    pub active_runs: u32,
    /// Absent for a context repository, and for one that is detached.
    pub settings: Option<RepositorySettingsBody>,
}

/// What the commands of the repository's agents run in, under the Docker and Kubernetes runners.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ToolingBody {
    /// The operator's tools image, which prepares the tools the repository declares.
    Default,
    /// The operator's tools image, with none of the tools the repository declares.
    None,
    /// An image of your own.
    Image {
        /// Its full name and digest, `registry/name@sha256:…`, from a registry the operator
        /// allows.
        image: String,
    },
}

impl From<&Tooling> for ToolingBody {
    fn from(tooling: &Tooling) -> Self {
        match tooling {
            Tooling::Default => Self::Default,
            Tooling::None => Self::None,
            Tooling::Image(image) => Self::Image {
                image: image.to_string(),
            },
        }
    }
}

/// The settings of a managed repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositorySettingsBody {
    /// How many runs it may have at once.
    #[validate(range(min = 1, max = 100))]
    pub concurrency: u32,
    /// Merges a pull request once its checks and its review pass, unless it touches a
    /// sensitive path.
    pub auto_merge: bool,
    /// When set, only the issues of these accounts become tickets.
    #[validate(length(min = 1, max = 100), custom(function = entries))]
    pub allowed_authors: Option<Vec<String>>,
    /// Globs whose change keeps auto-merge off, on top of the workspace's. `**`
    /// stands for any number of directories, `*` for any part of a name.
    #[validate(length(max = 100), custom(function = globs))]
    pub sensitive_paths: Vec<String>,
    /// The labels that put a ticket ahead of the others, the most urgent first, case ignored. A
    /// ticket that carries none of them comes after those that do.
    #[validate(length(max = 100), custom(function = entries), custom(function = distinct))]
    pub priority_labels: Vec<String>,
    /// Globs of the files the workspace's sensitive paths leave alone in this repository.
    #[validate(length(max = 100), custom(function = globs))]
    pub allowed_paths: Vec<String>,
    pub tooling: ToolingBody,
}

fn entries(values: &[String]) -> Result<(), ValidationError> {
    if values
        .iter()
        .all(|v| !v.is_empty() && v.len() <= 255 && v.trim() == v && !v.contains(char::is_control))
    {
        Ok(())
    } else {
        Err(ValidationError::new("entry")
            .with_message("each one 1 to 255 bytes, on one line, with no space around it".into()))
    }
}

pub(super) fn globs(values: &[String]) -> Result<(), ValidationError> {
    if values.iter().all(|glob| is_glob(glob)) {
        Ok(())
    } else {
        Err(ValidationError::new("glob").with_message(
            "each one 1 to 255 bytes on one line, at most 16 names deep, no `/` at either end or \
             doubled, no `.` or `..`, and `**` alone between slashes"
                .into(),
        ))
    }
}

/// A label ranked twice would have a place it never takes.
fn distinct(values: &[String]) -> Result<(), ValidationError> {
    let labels: BTreeSet<_> = values.iter().map(|label| label.to_lowercase()).collect();
    if labels.len() == values.len() {
        Ok(())
    } else {
        Err(ValidationError::new("distinct").with_message("each one once, case ignored".into()))
    }
}

impl From<&RepositorySettings> for RepositorySettingsBody {
    fn from(settings: &RepositorySettings) -> Self {
        Self {
            concurrency: settings.concurrency.get(),
            auto_merge: settings.auto_merge,
            allowed_authors: settings.allowed_authors.clone(),
            sensitive_paths: settings.sensitive_paths.clone(),
            priority_labels: settings.priority_labels.clone(),
            allowed_paths: settings.allowed_paths.clone(),
            tooling: (&settings.tooling).into(),
        }
    }
}

fn tooling(body: ToolingBody, registries: &AllowedHosts) -> Result<Tooling, ApiError> {
    let image = match body {
        ToolingBody::Default => return Ok(Tooling::Default),
        ToolingBody::None => return Ok(Tooling::None),
        ToolingBody::Image { image } => image,
    };
    let refused = |reason: String| ApiError::field("tooling.image", reason);
    let image = ToolsImage::parse(&image).map_err(|error| refused(error.to_string()))?;
    if image.is_from(registries) {
        Ok(Tooling::Image(image))
    } else {
        Err(refused(format!(
            "the operator does not allow the registry {}",
            image.registry()
        )))
    }
}

impl RepositorySettingsBody {
    /// The settings, with a tools image of one of `registries` alone.
    fn settings(self, registries: &AllowedHosts) -> Result<RepositorySettings, ApiError> {
        let settings = self;
        Ok(RepositorySettings {
            concurrency: NonZeroU32::new(settings.concurrency).unwrap_or(NonZeroU32::MIN),
            auto_merge: settings.auto_merge,
            allowed_authors: settings.allowed_authors,
            sensitive_paths: settings.sensitive_paths,
            priority_labels: settings.priority_labels,
            allowed_paths: settings.allowed_paths,
            tooling: tooling(settings.tooling, registries)?,
        })
    }
}

/// The repositories to attach, all of them or none.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachRepositoriesRequest {
    /// The workspace's forge connection that reaches them.
    pub connection_id: Uuid,
    pub usage: UsageResponse,
    /// As the connection lists them.
    #[validate(length(min = 1, max = 100))]
    pub paths: Vec<String>,
}

/// The projects a repository is in, all replaced.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssignProjectsRequest {
    /// The default project alone when empty.
    #[validate(length(max = 50))]
    pub project_ids: BTreeSet<Uuid>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepositoriesQuery {
    pub project_id: Option<Uuid>,
    pub usage: Option<UsageResponse>,
    /// Those reached through one forge connection.
    pub connection_id: Option<Uuid>,
    /// Matches part of the path, case ignored.
    pub q: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryPath {
    pub repository_id: String,
}

fn repository(view: &View<'_>, repo: &RepoRef, attached: Option<&Attached>) -> RepositoryResponse {
    let active_runs = view
        .runs()
        .filter(|r| r.is_active() && r.repository.as_ref() == Some(repo))
        .count();
    let usage = attached.map_or(Usage::Managed, |a| a.usage);
    RepositoryResponse {
        id: repository_id(repo),
        forge_id: repo.forge.0.clone(),
        forge_kind: repo.forge.kind().into(),
        path: repo.path.clone(),
        url: repo.web_url(),
        project_ids: view
            .projects_of(repo)
            .map(|project| project.id.to_string())
            .collect(),
        usage: usage.into(),
        connection_id: attached.map(|a| a.connection.to_string()),
        active_runs: u32::try_from(active_runs).unwrap_or(u32::MAX),
        settings: attached
            .filter(|_| usage == Usage::Managed)
            .map(|a| (&a.settings).into()),
    }
}

async fn list_repositories(
    State(state): State<AppState>,
    seat: Seat,
    Query(query): Query<RepositoriesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<RepositoryResponse>>, ApiError> {
    page.validate()?;
    let needle = query.q.as_deref().map(str::to_lowercase);
    let answer = state.with_view(&seat, |view| {
        let mut repositories: Vec<_> = view
            .scope
            .attached()
            .filter(|(repo, attached)| {
                view.within(repo, query.project_id)
                    && query.usage.is_none_or(|u| attached.usage == u.into())
                    && query.connection_id.is_none_or(|c| attached.connection == c)
                    && needle
                        .as_ref()
                        .is_none_or(|n| repo.path.to_lowercase().contains(n.as_str()))
            })
            .collect();
        repositories.sort_by(|(a, _), (b, _)| (&a.path, &a.forge).cmp(&(&b.path, &b.forge)));
        page.page(repositories, |(repo, attached)| {
            repository(view, repo, Some(attached))
        })
    });
    Ok(Json(answer))
}

/// The repository the path names, unless its id is none.
fn named(path: &RepositoryPath) -> Result<RepoRef, ApiError> {
    parse_repository_id(&path.repository_id).ok_or_else(|| not_found(path))
}

fn not_found(path: &RepositoryPath) -> ApiError {
    ApiError::NotFound(format!("repository {}", path.repository_id))
}

async fn get_repository(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<RepositoryPath>,
) -> Result<Json<RepositoryResponse>, ApiError> {
    let repo = named(&path)?;
    let attached = seat.scope.attachment(&repo);
    if attached.is_none() && !seat.scope.knows(&repo) {
        return Err(not_found(&path));
    }
    Ok(Json(state.with_view(&seat, |view| {
        repository(view, &repo, attached)
    })))
}

async fn attach_repositories(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<AttachRepositoriesRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let repositories = auth.accounts().repositories();
    repositories
        .attach(
            seat.workspace.id,
            request.connection_id,
            request.usage.into(),
            &request.paths,
            repositories.now().await?,
        )
        .await?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        connection = %request.connection_id,
        usage = ?request.usage,
        repositories = ?request.paths,
        "attached repositories"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn update_settings(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<RepositoryPath>,
    headers: HeaderMap,
    request: Result<Json<RepositorySettingsBody>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let repo = named(&path)?;
    let settings = body(request)?.settings(&state.config().allowed_hosts)?;
    let managed = auth
        .accounts()
        .repositories()
        .update_settings(seat.workspace.id, &repo, &settings)
        .await?;
    if !managed {
        return Err(not_found(&path));
    }
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        repository = %repo,
        ?settings,
        "changed a repository's settings"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn assign_projects(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<RepositoryPath>,
    headers: HeaderMap,
    request: Result<Json<AssignProjectsRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let repo = named(&path)?;
    let projects = body(request)?.project_ids;
    let assigned = auth
        .accounts()
        .projects()
        .assign(seat.workspace.id, &repo, &projects)
        .await;
    assigned.map_err(|error| match error {
        ProjectError::UnknownProject => ApiError::field("projectIds", error.to_string()),
        ProjectError::UnknownRepository => not_found(&path),
        error => error.into(),
    })?;
    tracing::info!(
        user = %seat.caller.user.id,
        workspace = %seat.workspace.id,
        repository = %repo,
        ?projects,
        "changed a repository's projects"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn detach_repository(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<RepositoryPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    seat.may_change(WorkspaceRole::Admin)?;
    let auth = from_ui(&state, &headers)?;
    let repo = named(&path)?;
    let repositories = auth.accounts().repositories();
    let now = repositories.now().await?;
    let detached = repositories.detach(seat.workspace.id, &repo, now).await?;
    if detached {
        tracing::info!(
            user = %seat.caller.user.id,
            workspace = %seat.workspace.id,
            repository = %repo,
            "detached a repository"
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

const ADMINS: &str = "`forbidden` for a member or a viewer, `session-required` for an API \
                      token, `cross-site` for any page but the UI's own.";

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/repositories",
            get_with(list_repositories, |op| {
                read(
                    op.tag(TAG_REPOSITORIES)
                        .summary("List the repositories")
                        .description("Those attached to the workspace, by path."),
                )
            })
            .post_with(attach_repositories, |op| {
                let op = op
                    .tag(TAG_REPOSITORIES)
                    .summary("Attach repositories")
                    .description(
                        "Owners and admins. Every one or none, from now on, with the default \
                         settings. One the workspace has already for the same usage keeps its \
                         settings.",
                    )
                    .security_requirement(SCHEME_SESSION)
                    .response::<204, ()>();
                let op = problem::<403>(op, ADMINS);
                let op = problem::<404>(op, "No such forge connection in the workspace.");
                let op = problem::<409>(
                    op,
                    "`held-elsewhere`: another workspace manages the repository `detail` names. \
                     `other-usage`: the workspace has it already for the other usage.",
                );
                problem::<422>(
                    op,
                    "`invalid`: a repository the connection does not reach, one to manage that \
                     its account does not administer, or more than a workspace holds.",
                )
            }),
        )
        .api_route(
            "/repositories/{repositoryId}",
            get_with(get_repository, |op| {
                read(
                    op.tag(TAG_REPOSITORIES)
                        .summary("Read a repository")
                        .description("One the workspace has, or managed before."),
                )
            })
            .delete_with(detach_repository, |op| {
                problem::<403>(
                    op.tag(TAG_REPOSITORIES)
                        .summary("Detach a repository")
                        .description(
                            "Owners and admins. Its runs are cancelled, and no ticket of it \
                             starts any more. What it did while the workspace managed it stays \
                             readable. 204 for one detached already.",
                        )
                        .security_requirement(SCHEME_SESSION)
                        .response::<204, ()>(),
                    ADMINS,
                )
            }),
        )
        .api_route(
            "/repositories/{repositoryId}/settings",
            put_with(update_settings, |op| {
                let op = op
                    .tag(TAG_REPOSITORIES)
                    .summary("Replace a repository's settings")
                    .description(
                        "Owners and admins. For a repository the workspace manages; they apply \
                         from the next pass, with no restart.",
                    )
                    .security_requirement(SCHEME_SESSION)
                    .response::<204, ()>();
                let op = problem::<403>(op, ADMINS);
                let op = problem::<404>(op, "The workspace manages no such repository.");
                problem::<422>(op, "`invalid`: a value outside its range.")
            }),
        )
        .api_route(
            "/repositories/{repositoryId}/projects",
            put_with(assign_projects, |op| {
                let op = op
                    .tag(TAG_REPOSITORIES)
                    .summary("Choose a repository's projects")
                    .description(
                        "Owners and admins. For a repository attached to the workspace. A ticket \
                         not started that depends on one with which it no longer shares a project \
                         goes to a person.",
                    )
                    .security_requirement(SCHEME_SESSION)
                    .response::<204, ()>();
                let op = problem::<403>(op, ADMINS);
                let op = problem::<404>(op, "The workspace has no such repository.");
                let op = problem::<409>(
                    op,
                    "`run-in-progress`: it would leave a project while a run is in progress on it.",
                );
                problem::<422>(op, "`invalid`: a project the workspace does not have.")
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_priority_label_ranked_twice() {
        let settings = RepositorySettingsBody {
            priority_labels: vec!["P1".into(), "p1".into()],
            ..RepositorySettingsBody::from(&RepositorySettings::default())
        };

        let errors = settings.validate().unwrap_err();

        assert!(errors.errors().contains_key("priority_labels"), "{errors}");
    }

    #[test]
    fn refuses_a_glob_too_deep_to_match_quickly() {
        let settings = |glob: String| RepositorySettingsBody {
            sensitive_paths: vec![glob],
            ..RepositorySettingsBody::from(&RepositorySettings::default())
        };

        assert!(settings("**/".repeat(15) + "a").validate().is_ok());
        assert!(settings("**/".repeat(16) + "a").validate().is_err());
    }

    fn settings_with(image: &str) -> Result<RepositorySettings, ApiError> {
        let settings = RepositorySettingsBody {
            tooling: ToolingBody::Image {
                image: image.to_owned(),
            },
            ..RepositorySettingsBody::from(&RepositorySettings::default())
        };
        settings.settings(&AllowedHosts(vec!["ghcr.io".into()]))
    }

    fn pinned(name: &str) -> String {
        format!("{name}@sha256:{}", "0a".repeat(32))
    }

    #[test]
    fn takes_a_pinned_tools_image_from_an_allowed_registry() {
        let settings = settings_with(&pinned("ghcr.io/acme/tools")).unwrap();

        assert!(matches!(settings.tooling, Tooling::Image(_)));
    }

    #[test]
    fn refuses_a_tools_image_unpinned_or_from_another_registry() {
        for image in [
            "ghcr.io/acme/tools:latest".to_owned(),
            pinned("registry.internal/acme/tools"),
        ] {
            let settings = settings_with(&image);

            assert!(settings.is_err(), "{image}");
        }
    }
}
