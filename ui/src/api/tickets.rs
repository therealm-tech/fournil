use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::{Path, Query};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{AttemptsResponse, CostResponse, Page, PageQuery, Time};
use super::{TAG_TICKETS, read};
use crate::error::ApiError;

/// A ticket: one issue of one repository, and its pull request. Its state comes from the
/// forge; its history, runs and costs from fournil's event log.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketSummaryResponse {
    /// Opaque; percent-encode it as one path segment.
    pub id: String,
    pub repository_id: String,
    pub issue: u64,
    /// Absent when fournil has not read the issue since it started.
    pub title: Option<String>,
    pub url: String,
    pub state: TicketStateResponse,
    /// When it entered its state.
    pub since: Option<Time>,
    pub milestone_title: Option<String>,
    pub pull_request: Option<PullRequestResponse>,
    pub attempts: AttemptsResponse,
    pub cost: CostResponse,
    pub budget_usd: f64,
    pub active_run_id: Option<String>,
    /// The tickets it waits on, from `Depends-on:` and the forge's own links.
    pub depends_on: Vec<String>,
    /// Set while a person must act, which they do on the forge.
    pub attention: Option<AttentionResponse>,
}

/// The `fournil::<state>` label of an open issue, or how a ticket left fournil.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TicketStateResponse {
    Ready,
    SpecCheck,
    WaitingUser,
    Blocked,
    Queued,
    Running,
    Publishing,
    Ci,
    Review,
    Merging,
    AwaitingMerge,
    NeedsHuman,
    /// Its pull request merged.
    Merged,
    /// Closed without a merge.
    Closed,
    /// Open, its label removed by a person.
    Untracked,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestResponse {
    pub number: u64,
    pub url: String,
    pub state: PullRequestStateResponse,
    pub ci: CiResponse,
    pub auto_merge: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestStateResponse {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CiResponse {
    /// The repository runs no CI on the pull request's head.
    None,
    Pending,
    Green,
    Red,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AttentionResponse {
    pub reason: AttentionReason,
    /// The agent's questions, for `questions`.
    pub questions: Vec<String>,
    /// Why fournil stopped, or why the pull request waits for a person.
    pub detail: Option<String>,
    pub since: Time,
    /// When fournil reminds the issue's author, for `questions`.
    pub reminder_at: Option<Time>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttentionReason {
    /// `waiting-user`: an agent asked; the issue's author answers on the issue.
    Questions,
    /// `needs-human`: fournil gave up; a person sets `ready` again.
    Stopped,
    /// `awaiting-merge`: every gate passed but auto-merge is off; a person merges.
    ToMerge,
}

/// A ticket, with what only its own page shows.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketResponse {
    #[serde(flatten)]
    pub summary: TicketSummaryResponse,
    /// The tickets that wait on it.
    pub blocks: Vec<String>,
    /// `fournil/<issue>`, once pushed.
    pub branch: Option<String>,
    /// The commit its latest author run started from.
    pub base_commit: Option<String>,
    /// Who last set it `ready`.
    pub ready_by: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketsQuery {
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub milestone_title: Option<String>,
    /// Comma-separated states, as `state` writes them.
    pub state: Option<String>,
    /// Only the tickets waiting on a person.
    pub attention: Option<bool>,
    /// Matches part of the title, or the issue number.
    pub q: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketPath {
    pub ticket_id: String,
}

async fn list_tickets(
    Query(_): Query<TicketsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<TicketSummaryResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

async fn get_ticket(Path(_): Path<TicketPath>) -> Result<Json<TicketResponse>, ApiError> {
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .api_route(
            "/tickets",
            get_with(list_tickets, |op| {
                read(
                    op.tag(TAG_TICKETS)
                        .summary("List the tickets")
                        .description("The latest to change state first."),
                )
            }),
        )
        .api_route(
            "/tickets/{ticketId}",
            get_with(get_ticket, |op| {
                read(op.tag(TAG_TICKETS).summary("Read a ticket").description(
                    "Its history is `GET /events?ticketId=`, its runs `GET /runs?ticketId=`.",
                ))
            }),
        )
}
