use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use aide::openapi::{MediaType, ReferenceOr, Response, SchemaObject};
use axum::extract::Query;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::events::EventResponse;
use super::runs::TranscriptEntryResponse;
use super::shared::Time;
use super::{TAG_UPDATES, read};
use crate::error::ApiError;

/// One message of the update stream: the SSE event's name is `kind`, its data the JSON of
/// the rest.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateResponse {
    /// A line the event log gained, about a repository the caller can read.
    Event(EventResponse),
    /// A step the session of the run named in `runId` gained.
    #[serde(rename_all = "camelCase")]
    Transcript {
        run_id: String,
        entry: TranscriptEntryResponse,
    },
    /// Sent every 15 seconds when nothing else is: how recent what the API serves is.
    #[serde(rename_all = "camelCase")]
    Heartbeat { indexed_at: Time },
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdatesQuery {
    /// Also stream the transcript of this run while it runs.
    pub run_id: Option<String>,
}

async fn stream_updates(
    Query(_): Query<UpdatesQuery>,
) -> Result<axum::response::Response, ApiError> {
    Err(ApiError::NotImplemented)
}

/// Documents the 200 as `text/event-stream`, which aide cannot infer from a handler.
fn event_stream(generator: &mut schemars::SchemaGenerator) -> ReferenceOr<Response> {
    let schema = generator.subschema_for::<UpdateResponse>();
    ReferenceOr::Item(Response {
        description: "Server-sent events; the stream resumes after the `Last-Event-ID` a \
                      client reconnects with."
            .into(),
        content: [(
            "text/event-stream".into(),
            MediaType {
                schema: Some(SchemaObject {
                    json_schema: schema,
                    external_docs: None,
                    example: None,
                }),
                ..MediaType::default()
            },
        )]
        .into(),
        ..Response::default()
    })
}

pub fn routes() -> ApiRouter {
    ApiRouter::new().api_route(
        "/updates",
        get_with(stream_updates, |op| {
            read(
                op.tag(TAG_UPDATES)
                    .summary("Follow what changes")
                    .description(
                        "The events the log gains from now on, and the transcript of one \
                         running run, as server-sent events.",
                    )
                    .with(|mut op| {
                        aide::generate::in_context(|ctx| {
                            let response = event_stream(&mut ctx.schema);
                            op.inner_mut()
                                .responses
                                .get_or_insert_with(Default::default)
                                .responses
                                .insert(aide::openapi::StatusCode::Code(200), response);
                        });
                        op
                    }),
            )
        }),
    )
}
