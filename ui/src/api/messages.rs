use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Query, State};
use domain::ticket::TicketId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::runs::RoleResponse;
use super::shared::{Page, PageQuery, Time};
use super::{TAG_MESSAGES, VIEWER, problem, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::index::{LoggedEvent, MessageRead};
use crate::state::AppState;
use crate::view::{View, list, repository_id, ticket_id};
use store_postgres::workspaces::WorkspaceRole;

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
    /// The runs the broker handed it to, oldest first, among those of the repositories the
    /// workspace held when they read it.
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

/// Whether one side of a message, its sender or one of its readers, matches the ticket, run
/// and repository filters.
fn side_matches(
    ticket: &TicketId,
    run: &str,
    query: &MessagesQuery,
    repositories: Option<&BTreeSet<&str>>,
) -> bool {
    query
        .ticket_id
        .as_ref()
        .is_none_or(|t| ticket_id(ticket) == *t)
        && query.run_id.as_ref().is_none_or(|r| r == run)
        && repositories.is_none_or(|r| r.contains(repository_id(&ticket.repo).as_str()))
}

/// Whether the event carries every field a message shows.
fn is_whole(posted: &LoggedEvent) -> bool {
    posted.text("project").is_some()
        && posted.text("text").is_some()
        && posted.run_id.is_some()
        && posted.text("role").and_then(RoleResponse::parse).is_some()
}

/// Who the broker handed the message to, in the repositories the workspace held then.
fn reads<'a>(view: &View<'a>, posted: &LoggedEvent) -> impl Iterator<Item = &'a MessageRead> {
    view.index
        .reads(&posted.id)
        .iter()
        .filter(|r| view.covers(&r.ticket.repo, r.at))
}

fn message(view: &View<'_>, posted: &LoggedEvent, ticket: &TicketId) -> Option<MessageResponse> {
    let reads = reads(view, posted)
        .filter_map(|r| {
            Some(MessageReadResponse {
                ticket_id: ticket_id(&r.ticket),
                repository_id: repository_id(&r.ticket.repo),
                run_id: r.run_id.clone(),
                role: RoleResponse::parse(&r.role)?,
                read_at: Time(r.at),
            })
        })
        .collect();
    Some(MessageResponse {
        id: posted.id.clone(),
        project_name: posted.text("project")?.to_owned(),
        ticket_id: ticket_id(ticket),
        repository_id: repository_id(&ticket.repo),
        run_id: posted.run_id.clone()?,
        role: RoleResponse::parse(posted.text("role")?)?,
        milestone_title: posted.text("milestone").map(str::to_owned),
        text: posted.text("text")?.to_owned(),
        posted_at: Time(posted.time),
        reads,
    })
}

async fn list_messages(
    State(state): State<AppState>,
    seat: Seat,
    Query(query): Query<MessagesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<MessageResponse>>, ApiError> {
    seat.require(WorkspaceRole::Member)?;
    page.validate()?;
    let repositories = list(query.repository_id.as_deref());
    let direction = query.direction.as_ref().unwrap_or(&MessageDirection::All);
    let needle = query.q.as_deref().map(str::to_lowercase);
    let answer = state.with_view(&seat, |view| {
        let messages: Vec<_> = view
            .index
            .messages()
            .rev()
            .filter_map(|posted| {
                let ticket = posted.ticket()?;
                if !view.attributes(&ticket.repo, posted.time, posted.workspace)
                    || query
                        .project_name
                        .as_ref()
                        .is_some_and(|p| posted.text("project") != Some(p.as_str()))
                    || query
                        .milestone_title
                        .as_ref()
                        .is_some_and(|m| posted.text("milestone") != Some(m.as_str()))
                    || needle.as_ref().is_some_and(|n| {
                        !posted
                            .text("text")
                            .unwrap_or_default()
                            .to_lowercase()
                            .contains(n.as_str())
                    })
                {
                    return None;
                }
                let outgoing = || {
                    side_matches(
                        &ticket,
                        posted.run_id.as_deref().unwrap_or_default(),
                        &query,
                        repositories.as_ref(),
                    )
                };
                let received = || {
                    reads(view, posted)
                        .any(|r| side_matches(&r.ticket, &r.run_id, &query, repositories.as_ref()))
                };
                let kept = match direction {
                    MessageDirection::All => outgoing() || received(),
                    MessageDirection::Sent => outgoing(),
                    MessageDirection::Received => received(),
                };
                kept.then_some((posted, ticket))
            })
            .filter(|(posted, _)| is_whole(posted))
            .collect();
        let answer = page.page(messages, |(posted, ticket)| message(view, posted, &ticket));
        Page {
            items: answer.items.into_iter().flatten().collect(),
            page: answer.page,
            per_page: answer.per_page,
            total: answer.total,
        }
    });
    Ok(Json(answer))
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new().api_route(
        "/messages",
        get_with(list_messages, |op| {
            problem::<403>(
                read(
                    op.tag(TAG_MESSAGES)
                        .summary("List the messages agents shared")
                        .description("Newest first."),
                ),
                VIEWER,
            )
        }),
    )
}
