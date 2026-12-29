//! Opening a ticket: the web UI holds no forge credential, so it checks what is asked and has a
//! publisher open the issue.

#[cfg(test)]
mod tests;

use aide::transform::TransformOperation;
use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use domain::repo::RepoRef;
use domain::repository::Usage;
use domain::ticket::{DraftError, TicketDraft, TicketId};
use domain::ticket_request::Opening;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::ticket_requests::Waited;
use store_postgres::workspaces::WorkspaceRole;
use validator::Validate;

use crate::access::Seat;
use crate::api::shared::body;
use crate::api::{TAG_TICKETS, from_ui, problem, read};
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::{Scope, parse_repository_id, parse_ticket_id, repository_id, ticket_id};

/// A ticket to open.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateTicketRequest {
    /// The managed repository whose code changes, by its `id`.
    pub repository_id: String,
    /// One line, 255 characters at most.
    pub title: String,
    /// Why the change is needed, its context and its constraints, in Markdown.
    pub description: String,
    /// Facts a test or a command can check once the change is done; one at least.
    #[validate(length(max = 100))]
    pub acceptance_criteria: Vec<String>,
    /// The tickets that must merge first: each a repository's `id`, `#`, then the issue's number.
    /// They share a project with this one.
    #[serde(default)]
    #[validate(length(max = 20))]
    pub depends_on: Vec<String>,
}

/// The issue just opened. It carries no `fournil::*` label: the ticket is listed once a maintainer
/// sets `fournil::ready`.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedTicketResponse {
    /// What another ticket's `dependsOn` takes.
    pub id: String,
    pub repository_id: String,
    pub issue: u64,
    /// The issue's page on its forge.
    pub url: String,
}

/// Whether a ticket of `repo` may depend on one of `other`: they share a project.
fn share_a_project(scope: &Scope, repo: &RepoRef, other: &RepoRef) -> bool {
    scope
        .projects
        .iter()
        .any(|p| p.repositories.contains(repo) && p.repositories.contains(other))
}

fn manages(scope: &Scope, repo: &RepoRef) -> bool {
    scope
        .attachment(repo)
        .is_some_and(|attached| attached.usage == Usage::Managed)
}

fn dependency(scope: &Scope, repo: &RepoRef, id: &str) -> Result<TicketId, ApiError> {
    let ticket = parse_ticket_id(id).ok_or_else(|| {
        ApiError::field(
            "dependsOn",
            "each one a repository's id, `#`, then an issue number",
        )
    })?;
    if manages(scope, &ticket.repo) && share_a_project(scope, repo, &ticket.repo) {
        Ok(ticket)
    } else {
        Err(ApiError::field(
            "dependsOn",
            format!("{ticket} is of no repository that shares a project with {repo}"),
        ))
    }
}

/// `text` with the line ends of the forges: a form on Windows sends `\r\n`.
fn unix(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// The ticket asked for, once everything the workspace itself can tell is checked.
fn draft(scope: &Scope, request: &CreateTicketRequest) -> Result<TicketDraft, ApiError> {
    let repo = parse_repository_id(&request.repository_id)
        .filter(|repo| manages(scope, repo))
        .ok_or_else(|| {
            ApiError::field("repositoryId", "the workspace manages no such repository")
        })?;
    let mut depends_on = Vec::new();
    for id in &request.depends_on {
        let ticket = dependency(scope, &repo, id)?;
        if !depends_on.contains(&ticket) {
            depends_on.push(ticket);
        }
    }
    let draft = TicketDraft {
        repo,
        title: request.title.trim().to_owned(),
        description: unix(&request.description),
        acceptance_criteria: request
            .acceptance_criteria
            .iter()
            .map(|criterion| unix(criterion))
            .collect(),
        depends_on,
    };
    draft.validate().map_err(|error| {
        let field = match error {
            DraftError::NoTitle | DraftError::Title => "title",
            DraftError::NoAcceptanceCriteria => "acceptanceCriteria",
            DraftError::TooManyDependencies => "dependsOn",
            DraftError::TooLong
            | DraftError::ControlCharacter
            | DraftError::DependencyInText
            | DraftError::QuickAction(_) => "description",
        };
        ApiError::field(field, error.to_string())
    })?;
    Ok(draft)
}

pub async fn create_ticket(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    request: Result<Json<CreateTicketRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<CreatedTicketResponse>), ApiError> {
    seat.require(WorkspaceRole::Member)?;
    let auth = if seat.caller.session.is_some() {
        from_ui(&state, &headers)?
    } else if seat.caller.creates_tickets {
        state.auth()?
    } else {
        return Err(ApiError::TokenReadsOnly);
    };
    let draft = draft(&seat.scope, &body(request)?)?;
    let user = seat.caller.user.id;
    let workspace = seat.workspace.id;
    auth.creations().create(user, workspace).await?;
    let waited = auth
        .accounts()
        .ticket_requests()
        .open(workspace, &draft)
        .await
        .map_err(|error| {
            // A publisher may have the request all the same.
            tracing::warn!(%user, %workspace, repo = %draft.repo, %error, "lost a ticket to open");
            ApiError::Unconfirmed
        })?;
    let Waited::Ended(opening) = waited else {
        tracing::warn!(%user, %workspace, repo = %draft.repo, "no publisher took the ticket to open");
        return Err(ApiError::PublisherAway);
    };
    tracing::info!(%user, %workspace, repo = %draft.repo, ?opening, "asked for a ticket");
    let refused = |dependency: &TicketId, why: &str| {
        Err(ApiError::field("dependsOn", format!("{dependency} {why}")))
    };
    match opening {
        Opening::Opened { issue } => {
            let ticket = TicketId {
                repo: draft.repo,
                issue,
            };
            let created = CreatedTicketResponse {
                id: ticket_id(&ticket),
                repository_id: repository_id(&ticket.repo),
                issue: issue.0,
                url: ticket.web_url(),
            };
            Ok((StatusCode::CREATED, Json(created)))
        }
        Opening::MissingDependency { dependency } => refused(&dependency, "does not exist"),
        Opening::ClosedDependency { dependency } => refused(
            &dependency,
            "is closed without a merge, so it can never be satisfied",
        ),
        Opening::Denied => Err(ApiError::ForgeRefused),
        Opening::Unavailable => Err(ApiError::Forge),
        Opening::Unconfirmed => Err(ApiError::Unconfirmed),
    }
}

pub fn describe(op: TransformOperation<'_>) -> TransformOperation<'_> {
    let op = read(op.tag(TAG_TICKETS).summary("Open a ticket").description(
        "Members, admins and owners, with a session or an API token that creates tickets. \
         Fournil opens the issue through the workspace's forge connection, with its acceptance \
         criteria as a checklist, its dependencies on a `Depends-on:` line and no `fournil::*` \
         label: a maintainer starts it on the forge. The answer waits for the forge, a minute at \
         most.",
    ))
    .response::<201, Json<CreatedTicketResponse>>();
    let op = problem::<403>(
        op,
        "`forbidden` for a viewer, `token-reads-only` for an API token that creates no ticket, \
         `cross-site` for a session on any page but the UI's own.",
    );
    let op = problem::<409>(
        op,
        "`forge-refused`: the forge refused the workspace's connection. Nothing was opened.",
    );
    let op = problem::<422>(
        op,
        "`invalid`: a repository the workspace does not manage; no title or no acceptance \
         criterion; a dependency that shares no project with the ticket, is missing or is closed \
         without a merge; a line that starts with `Depends-on:` or, on GitLab, that is a quick \
         action.",
    );
    let op = problem::<429>(op, "`too-many-tickets`, with `Retry-After`.");
    let op = problem::<502>(
        op,
        "`forge-unavailable`: the forge did not answer. Nothing was opened.",
    );
    let op = problem::<503>(
        op,
        "`publisher-unavailable`: no publisher took the ticket in time, as none runs or all are \
         busy. Nothing was opened. `unavailable`: \
         the database did not answer.",
    );
    problem::<504>(
        op,
        "`ticket-unconfirmed`: the issue may have been opened. Look on the forge before asking \
         again.",
    )
}
