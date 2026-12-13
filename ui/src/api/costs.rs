use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::Query;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{CostResponse, Page, PageQuery, Time};
use super::{TAG_COSTS, read};
use crate::error::ApiError;

/// What the matching runs spent, for one value of `groupBy`.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostGroupResponse {
    /// The day as `YYYY-MM-DD` in UTC, or the id or name of the ticket, milestone, repository
    /// or project.
    pub key: String,
    pub cost: CostResponse,
    pub runs: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CostGrouping {
    Day,
    Ticket,
    Milestone,
    Repository,
    Project,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostsQuery {
    pub group_by: CostGrouping,
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub milestone_title: Option<String>,
    pub ticket_id: Option<String>,
    /// The runs started at or after it.
    pub since: Option<Time>,
    /// The runs started before it.
    pub until: Option<Time>,
}

async fn list_costs(
    Query(_): Query<CostsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<CostGroupResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
    ApiRouter::new().api_route(
        "/costs",
        get_with(list_costs, |op| {
            read(
                op.tag(TAG_COSTS)
                    .summary("Sum what runs spent")
                    .description(
                        "Days newest first; tickets, milestones, repositories and projects \
                         most expensive first.",
                    ),
            )
        }),
    )
}
