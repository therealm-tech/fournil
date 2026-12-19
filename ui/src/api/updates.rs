use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use aide::openapi::{MediaType, ReferenceOr, Response, SchemaObject};
use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::response::sse::{Event, Sse};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_stream::wrappers::ReceiverStream;

use super::events::{self, EventResponse};
use super::runs::{self, TranscriptEntryResponse};
use super::shared::Time;
use super::{TAG_UPDATES, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::index::Run;
use crate::state::AppState;
use crate::transcript::TranscriptFile;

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

/// How long a stream stays silent before it sends a heartbeat.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// How often a stream looks for what a running session added to its transcript.
const TRANSCRIPT_POLL: Duration = Duration::from_secs(1);
/// How many events a stream reads from the index at once.
const BATCH: usize = 100;

/// Where a stream stands, sent as the id of every message so that a client resumes from it:
/// the last event it went past, and how many transcript entries it sent. Opaque to clients.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Cursor {
    event: Option<String>,
    transcript: Option<u64>,
}

impl Cursor {
    fn parse(id: &str) -> Option<Self> {
        let (event, transcript) = id.rsplit_once('.')?;
        Some(Self {
            event: (!event.is_empty()).then(|| event.to_owned()),
            transcript: if transcript.is_empty() {
                None
            } else {
                Some(transcript.parse().ok()?)
            },
        })
    }

    fn id(&self) -> String {
        format!(
            "{}.{}",
            self.event.as_deref().unwrap_or_default(),
            self.transcript.map_or_default(|t| t.to_string())
        )
    }
}

fn message(update: &UpdateResponse, cursor: Option<&Cursor>) -> Option<Event> {
    let Ok(serde_json::Value::Object(mut data)) = serde_json::to_value(update) else {
        return None;
    };
    let kind = data.remove("kind")?;
    let mut event = Event::default()
        .event(kind.as_str()?)
        .json_data(data)
        .ok()?;
    if let Some(cursor) = cursor {
        event = event.id(cursor.id());
    }
    Some(event)
}

/// One client's stream: what the log gains, the transcript of `run` while it runs, and a
/// heartbeat when nothing else goes out. The caller's membership, role and the repositories
/// the workspace reads are read again before each batch. Ends when the client leaves, the UI
/// stops, the caller is no member any more, or the viewer expires: the client then reconnects
/// with `Last-Event-ID`, and its request is authorized afresh.
struct Follower {
    state: AppState,
    seat: Seat,
    run: Option<String>,
    next: usize,
    cursor: Cursor,
    transcript: Option<TranscriptFile>,
    sender: mpsc::Sender<Result<Event, Infallible>>,
}

impl Follower {
    async fn send(&self, update: &UpdateResponse, with_cursor: bool) -> bool {
        let Some(event) = message(update, with_cursor.then_some(&self.cursor)) else {
            return true;
        };
        self.sender.send(Ok(event)).await.is_ok()
    }

    /// Sends the events the index gained, up to a batch and to the first `upto`; `None` once the
    /// client left, else whether a whole batch went out, so that more may wait.
    async fn send_events(&mut self, upto: usize) -> Option<bool> {
        let (updates, next, last) = self.state.with_view(&self.seat, |view| {
            let events = view.index.events();
            let end = events.len().min(upto).min(self.next + BATCH);
            let updates: Vec<_> = events
                .get(self.next..end)
                .unwrap_or_default()
                .iter()
                .map(|e| {
                    let update = events::shows(view, e)
                        .then(|| UpdateResponse::Event(EventResponse::new(view, e)));
                    (e.id.clone(), update)
                })
                .collect();
            (updates, end, end - self.next == BATCH)
        });
        self.next = next.max(self.next);
        for (id, update) in updates {
            self.cursor.event = Some(id);
            if let Some(update) = update
                && !self.send(&update, true).await
            {
                return None;
            }
        }
        Some(last)
    }

    /// Sends the entries the transcript gained; `false` once the client left.
    async fn send_transcript(&mut self) -> bool {
        let Some(run) = self.run.clone().filter(|_| self.seat.reads_agents()) else {
            return true;
        };
        if self.transcript.is_none() {
            let Some(path) = runs::transcript_path(&self.state, &run).await else {
                return true;
            };
            tracing::debug!(run, path = %path.display(), "following a transcript");
            self.transcript = Some(TranscriptFile::new(path));
        }
        let Some(mut file) = self.transcript.take() else {
            return true;
        };
        let read = tokio::task::spawn_blocking(move || {
            let entries = file.read_new();
            (file, entries)
        })
        .await;
        let (file, entries) = match read {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(run, %error, "reading the transcript failed");
                return true;
            }
        };
        self.transcript = Some(file);
        let entries = match entries {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(run, %error, "cannot read the transcript");
                return true;
            }
        };
        let from = self.cursor.transcript.unwrap_or(0);
        for entry in entries.into_iter().filter(|e| e.index >= from) {
            self.cursor.transcript = Some(entry.index + 1);
            let update = UpdateResponse::Transcript {
                run_id: run.clone(),
                entry,
            };
            if !self.send(&update, true).await {
                return false;
            }
        }
        true
    }

    fn run_is_active(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| self.state.index().run(run).is_some_and(Run::is_active))
    }

    async fn follow(mut self) {
        let mut log = self.state.subscribe();
        let mut heartbeat = Instant::now() + HEARTBEAT;
        let left = Duration::try_from(self.seat.expires().duration_since(jiff::Timestamp::now()))
            .unwrap_or_default();
        let expiry = Instant::now() + left;
        loop {
            log.borrow_and_update();
            // Counted before the seat is read again, so that no event ingested after a member
            // was removed or demoted goes out under the seat they had.
            let ingested = self.state.index().events().len();
            match self.seat.again(&self.state).await {
                Ok(Some(seat)) => self.seat = seat,
                Ok(None) => {
                    tracing::debug!("update stream ended: its caller left the workspace");
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error, "update stream ended: cannot read its caller's seat");
                    return;
                }
            }
            let Some(more) = self.send_events(ingested).await else {
                return;
            };
            if !self.send_transcript().await {
                return;
            }
            if more {
                continue;
            }
            let polling = self.run_is_active();
            tokio::select! {
                () = self.state.stopping().cancelled() => return,
                () = self.sender.closed() => return,
                () = tokio::time::sleep_until(expiry) => {
                    tracing::debug!("update stream ended for its viewer to be authorized again");
                    return;
                }
                changed = log.changed() => if changed.is_err() { return },
                () = tokio::time::sleep(TRANSCRIPT_POLL), if polling => {}
                () = tokio::time::sleep_until(heartbeat) => {
                    let indexed_at = self.state.index().indexed_at().unwrap_or_else(jiff::Timestamp::now);
                    let update = UpdateResponse::Heartbeat { indexed_at: Time(indexed_at) };
                    if !self.send(&update, false).await {
                        return;
                    }
                    heartbeat = Instant::now() + HEARTBEAT;
                }
            }
        }
    }
}

/// How many entries the run's transcript holds now: where a new stream starts it.
async fn transcript_length(state: &AppState, run: &str) -> u64 {
    let Some(path) = runs::transcript_path(state, run).await else {
        return 0;
    };
    let read = tokio::task::spawn_blocking(move || TranscriptFile::new(path).read_new()).await;
    match read {
        Ok(Ok(entries)) => entries.last().map_or(0, |e| e.index + 1),
        Ok(Err(error)) => {
            tracing::warn!(run, %error, "cannot read the transcript");
            0
        }
        Err(error) => {
            tracing::warn!(run, %error, "reading the transcript failed");
            0
        }
    }
}

async fn stream_updates(
    State(state): State<AppState>,
    seat: Seat,
    headers: HeaderMap,
    Query(query): Query<UpdatesQuery>,
) -> Result<axum::response::Response, ApiError> {
    if let Some(run) = &query.run_id {
        runs::visible(&state, &seat, run)?;
    }
    // A viewer follows the run's events, never its transcript.
    let run_id = query.run_id.filter(|_| seat.reads_agents());
    let resumed = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(Cursor::parse);
    let (next, cursor) = {
        let index = state.index();
        let newest = index.events().last().map(|e| e.id.clone());
        match resumed {
            Some(cursor) => {
                let next = match &cursor.event {
                    Some(id) => index.position(id).map_or(index.events().len(), |p| p + 1),
                    None => 0,
                };
                (next, cursor)
            }
            None => (
                index.events().len(),
                Cursor {
                    event: newest,
                    transcript: None,
                },
            ),
        }
    };
    let mut cursor = cursor;
    if let Some(run) = &run_id
        && cursor.transcript.is_none()
    {
        cursor.transcript = Some(transcript_length(&state, run).await);
    }
    tracing::debug!(run = run_id, next, "update stream opened");
    let (sender, receiver) = mpsc::channel(16);
    let follower = Follower {
        state,
        seat,
        run: run_id,
        next,
        cursor,
        transcript: None,
        sender,
    };
    tokio::spawn(follower.follow());
    Ok(Sse::new(ReceiverStream::new(receiver)).into_response())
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

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new().api_route(
        "/updates",
        get_with(stream_updates, |op| {
            read(
                op.tag(TAG_UPDATES)
                    .summary("Follow what changes")
                    .description(
                        "The events the log gains from now on, and the transcript of one \
                         running run, as server-sent events. Not found when the caller may not \
                         read that transcript.",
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
