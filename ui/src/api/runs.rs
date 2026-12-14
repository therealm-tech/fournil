use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::{Path, Query};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{CostResponse, Page, PageQuery, Time};
use super::{TAG_RUNS, read};
use crate::error::ApiError;

/// One run of an agent: on a ticket, or making a release commit.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryResponse {
    pub id: String,
    /// Absent for a `releaser` run.
    pub ticket_id: Option<String>,
    /// The version a `releaser` run makes the release commit of.
    pub release_version: Option<String>,
    pub repository_id: String,
    pub role: RoleResponse,
    pub model: String,
    /// Absent while it runs.
    pub end: Option<RunEndResponse>,
    /// The agent's outcome, when `end` is `finished`: `done`, `needs_input`, `approve`,
    /// `request_changes`…
    pub outcome: Option<String>,
    /// Whether it resumed an earlier run's session.
    pub resumed: bool,
    pub cost: CostResponse,
    pub started_at: Time,
    pub ended_at: Option<Time>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoleResponse {
    SpecCheck,
    Author,
    Reviewer,
    Releaser,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunEndResponse {
    /// The agent gave an outcome.
    Finished,
    BudgetSpent,
    Cancelled,
    /// The engine stopped with no outcome.
    Crashed,
    /// It died with fournil.
    Interrupted,
}

/// A run, with what only its own page shows.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunResponse {
    #[serde(flatten)]
    pub summary: RunSummaryResponse,
    /// The commit it started from, which holds the skills it loaded.
    pub base_commit: String,
    pub session: Option<String>,
}

/// One step of a run's session, as its engine recorded it. Everything in it was written by
/// an agent or read by one: show it as untrusted text, never as markup.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptEntryResponse {
    /// Its position in the transcript, from 0.
    pub index: u64,
    pub kind: TranscriptEntryKind,
    /// The tool's name, for `tool_call` and `tool_result`.
    pub tool: Option<String>,
    /// What shows by default: the message, or what the tool was called on.
    pub text: String,
    /// What shows on demand: a tool's input or output.
    pub detail: Option<String>,
    pub at: Option<Time>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptEntryKind {
    /// What fournil sent the agent.
    Input,
    /// What the agent wrote.
    Agent,
    ToolCall,
    ToolResult,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunsQuery {
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub ticket_id: Option<String>,
    pub milestone_title: Option<String>,
    /// `true` for the runs still going, `false` for those that ended.
    pub active: Option<bool>,
    /// The runs started at or after it.
    pub since: Option<Time>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunPath {
    pub run_id: String,
}

async fn list_runs(
    Query(_): Query<RunsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<RunSummaryResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

async fn get_run(Path(_): Path<RunPath>) -> Result<Json<RunResponse>, ApiError> {
    Err(ApiError::NotImplemented)
}

async fn get_transcript(
    Path(_): Path<RunPath>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<TranscriptEntryResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .api_route(
            "/runs",
            get_with(list_runs, |op| {
                read(
                    op.tag(TAG_RUNS)
                        .summary("List the runs")
                        .description("The latest started first."),
                )
            }),
        )
        .api_route(
            "/runs/{runId}",
            get_with(get_run, |op| read(op.tag(TAG_RUNS).summary("Read a run"))),
        )
        .api_route(
            "/runs/{runId}/transcript",
            get_with(get_transcript, |op| {
                read(
                    op.tag(TAG_RUNS)
                        .summary("Read a run's transcript")
                        .description(
                            "Oldest first. The entries a running session adds come through \
                             `GET /updates?runId=`.",
                        ),
                )
            }),
        )
}
