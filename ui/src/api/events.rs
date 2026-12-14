use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::{Query, State};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{Page, PageQuery, Time};
use super::{TAG_EVENTS, read};
use crate::access::Viewer;
use crate::error::ApiError;
use crate::index::{LoggedEvent, MESSAGE_POSTED};
use crate::state::AppState;
use crate::view::{View, list, repository_id, ticket_id};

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

impl EventResponse {
    pub fn new(event: &LoggedEvent) -> Self {
        Self {
            id: event.id.clone(),
            kind: event.kind.clone(),
            source: event.source.clone(),
            subject: event.subject.clone(),
            time: Time(event.time),
            correlation_id: event.correlation_id.clone(),
            repository_id: event.repository.as_ref().map(repository_id),
            ticket_id: event.ticket().as_ref().map(ticket_id),
            run_id: event.run_id.clone(),
            needs_attention: event.needs_attention,
            data: event.data.clone(),
        }
    }
}

/// Whether the event is about a managed repository the caller can read, or about none and the
/// caller reads everything: an event of no repository, such as the operator's spend, is
/// operator-wide. A message an agent posted shows only to whom may see its run's work.
pub fn shows(view: &View<'_>, event: &LoggedEvent) -> bool {
    event.repository.as_ref().map_or_else(
        || view.viewer.reads_everything(),
        |repo| {
            view.repository(repo).is_some()
                && (event.kind != MESSAGE_POSTED
                    || event
                        .run_id
                        .as_ref()
                        .is_some_and(|run| view.shows_work(run, repo)))
        },
    )
}

async fn list_events(
    State(state): State<AppState>,
    viewer: Viewer,
    Query(query): Query<EventsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<EventResponse>>, ApiError> {
    page.validate()?;
    let repositories = list(query.repository_id.as_deref());
    let types = list(query.kind.as_deref());
    state.learn_mirrors_of_messages(&viewer).await;
    state.with_view(&viewer, |view| {
        let events = view.index.events();
        let end = match &query.until_id {
            Some(id) => view
                .index
                .position(id)
                .filter(|p| shows(view, &events[*p]))
                .map(|p| p + 1)
                .ok_or_else(|| ApiError::BadRequest(format!("no event has the id `{id}`")))?,
            None => events.len(),
        };
        let matching: Vec<_> = events[..end]
            .iter()
            .rev()
            .filter(|event| {
                shows(view, event)
                    && query.project_name.as_ref().is_none_or(|name| {
                        event.text("project") == Some(name.as_str())
                            || event
                                .repository
                                .as_ref()
                                .and_then(|r| view.project_of(r))
                                .is_some_and(|p| p.name == *name)
                    })
                    && repositories.as_ref().is_none_or(|r| {
                        event
                            .repository
                            .as_ref()
                            .is_some_and(|repo| r.contains(repository_id(repo).as_str()))
                    })
                    && query
                        .milestone_title
                        .as_ref()
                        .is_none_or(|m| event.text("milestone") == Some(m.as_str()))
                    && query
                        .ticket_id
                        .as_ref()
                        .is_none_or(|t| event.ticket().is_some_and(|et| ticket_id(&et) == *t))
                    && query
                        .run_id
                        .as_ref()
                        .is_none_or(|r| event.run_id.as_ref() == Some(r))
                    && types
                        .as_ref()
                        .is_none_or(|t| t.contains(event.kind.as_str()))
                    && query
                        .needs_attention
                        .is_none_or(|a| a == event.needs_attention)
                    && query.since.is_none_or(|since| event.time >= since.0)
            })
            .collect();
        Ok(Json(page.page(matching, EventResponse::new)))
    })
}

pub fn routes() -> ApiRouter<AppState> {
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
