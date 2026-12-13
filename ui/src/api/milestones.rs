use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::{Path, Query};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{CostResponse, Page, PageQuery, Time};
use super::{TAG_MILESTONES, read};
use crate::error::ApiError;

/// The milestones of one title across the repositories of a project, which fournil releases
/// each on its own.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneResponse {
    /// The version it releases.
    pub title: String,
    pub project_name: String,
    pub state: MilestoneStateResponse,
    pub repositories: Vec<MilestoneRepositoryResponse>,
    pub tickets: MilestoneTicketsResponse,
    /// What its tickets' runs spent.
    pub cost: CostResponse,
    pub limit_usd: Option<f64>,
    /// Every run of its tickets, retries included.
    pub runs: u32,
    /// Its tickets that waited on a person at some point.
    pub tickets_needing_a_person: u32,
    /// When the first run of one of its tickets started.
    pub started_at: Option<Time>,
    /// When its last repository published its release.
    pub released_at: Option<Time>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneStateResponse {
    /// Open in at least one repository.
    Open,
    /// Closed everywhere, with a release still to publish.
    Closed,
    /// Released in every repository.
    Released,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneTicketsResponse {
    pub open: u32,
    pub merged: u32,
    pub total: u32,
}

/// The milestone in one repository.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneRepositoryResponse {
    pub repository_id: String,
    pub url: String,
    pub open: bool,
    pub open_tickets: u32,
    pub closed_tickets: u32,
    /// While it is open: what stands between it and its release.
    pub next_release: Option<ReleaseReadinessResponse>,
    /// Once published.
    pub release_url: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseReadinessResponse {
    /// When on, fournil closes the milestone itself once every check passes; otherwise a
    /// person closes it.
    pub auto_release: bool,
    pub checks: Vec<ReleaseCheckResponse>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCheckResponse {
    pub check: ReleaseCheck,
    pub passed: bool,
    /// What it waits on, such as the open tickets or the time left of the grace delay.
    pub detail: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseCheck {
    ClosedTicket,
    NoOpenTicket,
    DefaultBranchGreen,
    GraceElapsed,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestonesQuery {
    /// Comma-separated: `open`, `closed`, `released`.
    pub state: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestonePath {
    pub project_name: String,
    pub milestone_title: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMilestonesPath {
    pub project_name: String,
}

async fn list_milestones(
    Path(_): Path<ProjectMilestonesPath>,
    Query(_): Query<MilestonesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<MilestoneResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

async fn get_milestone(Path(_): Path<MilestonePath>) -> Result<Json<MilestoneResponse>, ApiError> {
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .api_route(
            "/projects/{projectName}/milestones",
            get_with(list_milestones, |op| {
                read(
                    op.tag(TAG_MILESTONES)
                        .summary("List a project's milestones")
                        .description("Open ones first, then by version, highest first."),
                )
            }),
        )
        .api_route(
            "/projects/{projectName}/milestones/{milestoneTitle}",
            get_with(get_milestone, |op| {
                read(op.tag(TAG_MILESTONES).summary("Read a milestone"))
            }),
        )
}
