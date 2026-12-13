use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::Query;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{CostResponse, Page, PageQuery, Time};
use super::{TAG_RELEASES, read};
use crate::error::ApiError;

/// A release one repository published: a tag on its default branch, and the forge's
/// release with the notes, at `url`.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseResponse {
    pub repository_id: String,
    pub version: String,
    pub tag: String,
    pub url: String,
    pub published_at: Time,
    /// What the runs of its milestone's tickets spent in this repository.
    pub cost: CostResponse,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleasesQuery {
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub version: Option<String>,
}

async fn list_releases(
    Query(_): Query<ReleasesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ReleaseResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
    ApiRouter::new().api_route(
        "/releases",
        get_with(list_releases, |op| {
            read(
                op.tag(TAG_RELEASES)
                    .summary("List the published releases")
                    .description("Latest first."),
            )
        }),
    )
}
