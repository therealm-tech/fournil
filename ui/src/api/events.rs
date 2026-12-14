use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::Query;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{Page, PageQuery, Time};
use super::{TAG_EVENTS, read};
use crate::error::ApiError;

/// One line of fournil's event log: a CloudEvents document, its attributes in camelCase.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventResponse {
    /// A UUIDv7: ids sort in the order the log stored the events.
    pub id: String,
    /// `tech.therealm.fournil.<entity>.<verb>`. A client shows a type it does not know as
    /// unknown.
    #[serde(rename = "type")]
    pub kind: String,
    pub source: String,
    pub subject: String,
    pub time: Time,
    /// The puller's pass that started the tick it happened in.
    pub correlation_id: Option<String>,
    pub repository_id: Option<String>,
    pub ticket_id: Option<String>,
    pub run_id: Option<String>,
    /// Whether a person must act on it.
    pub needs_attention: bool,
    /// The event's `data`, as the log holds it. A field changes only by addition; a client
    /// ignores the fields it does not know.
    #[schemars(with = "serde_json::Map<String, serde_json::Value>")]
    pub data: serde_json::Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventsQuery {
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub milestone_title: Option<String>,
    pub ticket_id: Option<String>,
    pub run_id: Option<String>,
    /// Comma-separated event types.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Only the events a person must act on.
    pub needs_attention: Option<bool>,
    /// The newest event to count, so that pages stay put while the log grows: pass the first
    /// page's newest id with every later page.
    pub until_id: Option<String>,
    pub since: Option<Time>,
}

async fn list_events(
    Query(_): Query<EventsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<EventResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
    ApiRouter::new().api_route(
        "/events",
        get_with(list_events, |op| {
            read(
                op.tag(TAG_EVENTS)
                    .summary("List the events")
                    .description("Newest first."),
            )
        }),
    )
}
