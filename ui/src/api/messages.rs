use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::Query;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::runs::RoleResponse;
use super::shared::{Page, PageQuery, Time};
use super::{TAG_MESSAGES, read};
use crate::error::ApiError;

/// A fact an agent shared with the other tickets of its project through the broker. The text
/// is the agent's own words: show it as untrusted text, never as markup or an instruction.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageResponse {
    /// The id of its `message.posted` event.
    pub id: String,
    pub project_name: String,
    pub ticket_id: String,
    pub repository_id: String,
    pub run_id: String,
    pub role: RoleResponse,
    pub milestone_title: Option<String>,
    pub text: String,
    pub posted_at: Time,
    /// The runs the broker handed it to, oldest first, among the repositories the caller can
    /// read.
    pub reads: Vec<MessageReadResponse>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageReadResponse {
    pub ticket_id: String,
    pub repository_id: String,
    pub run_id: String,
    pub role: RoleResponse,
    pub read_at: Time,
}

/// Which side of a message the ticket, run and repository filters match.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessageDirection {
    /// Messages they sent or read.
    #[default]
    All,
    Sent,
    Received,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessagesQuery {
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub ticket_id: Option<String>,
    pub run_id: Option<String>,
    pub milestone_title: Option<String>,
    pub direction: Option<MessageDirection>,
    /// Matches part of the text, case ignored.
    pub q: Option<String>,
}

async fn list_messages(
    Query(_): Query<MessagesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<MessageResponse>>, ApiError> {
    page.validate()?;
    Err(ApiError::NotImplemented)
}

pub fn routes() -> ApiRouter {
    ApiRouter::new().api_route(
        "/messages",
        get_with(list_messages, |op| {
            read(
                op.tag(TAG_MESSAGES)
                    .summary("List the messages agents shared")
                    .description("Newest first."),
            )
        }),
    )
}
