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
use crate::state::AppState;

/// The release of one repository's closed milestone: a release pull request a person merges,
/// then a tag on its merge commit and the forge's release.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseResponse {
    pub repository_id: String,
    pub version: String,
    pub state: ReleaseStateResponse,
    /// Once opened.
    pub pull_request: Option<ReleasePullRequestResponse>,
    /// The release note, in Markdown: the one in the release pull request until it merges,
    /// with a person's edits, then the published one. Written from pull request titles an
    /// agent or a person wrote: render it as untrusted Markdown.
    pub notes: Option<String>,
    /// The forge's release, once published.
    pub url: Option<String>,
    pub published_at: Option<Time>,
    /// Why it cannot go on, when `stuck`.
    pub reason: Option<String>,
    /// What the runs of its milestone's tickets spent in this repository.
    pub cost: CostResponse,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseStateResponse {
    /// The release commit is being made.
    Preparing,
    /// The release pull request waits for a person to merge it.
    AwaitingMerge,
    Published,
    /// It cannot go on until a person acts.
    Stuck,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePullRequestResponse {
    pub number: u64,
    pub url: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleasesQuery {
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub version: Option<String>,
    /// Comma-separated states, as `state` writes them.
    pub state: Option<String>,
}

async fn list_releases(
    Query(_): Query<ReleasesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ReleaseResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new().api_route(
        "/releases",
        get_with(list_releases, |op| {
            read(
                op.tag(TAG_RELEASES)
                    .summary("List the releases")
                    .description("The latest milestone closed first."),
            )
        }),
    )
}
