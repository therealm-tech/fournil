use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use axum::Json;
use axum::extract::{Path, Query, State};
use domain::run::RunId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{CostResponse, Page, PageQuery, Time};
use super::{TAG_RUNS, read};
use crate::access::Viewer;
use crate::error::ApiError;
use crate::index::Run;
use crate::state::AppState;
use crate::transcript::{self, TranscriptFile};
use crate::view::{Spent, list, repository_id, ticket_id};

/// One run of an agent: on a ticket, or making a release commit.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryResponse {
    pub id: String,
    /// Absent for a `releaser` run.
    pub ticket_id: Option<String>,
    /// The version a `releaser` run makes the release commit of.
    pub release_version: Option<String>,
    pub repository_id: String,
    pub role: RoleResponse,
    pub model: String,
    /// Absent while it runs.
    pub end: Option<RunEndResponse>,
    /// The agent's outcome, when `end` is `finished`: `done`, `needs_input`, `approve`,
    /// `request_changes`…
    pub outcome: Option<String>,
    /// Whether it resumed an earlier run's session.
    pub resumed: bool,
    pub cost: CostResponse,
    pub started_at: Time,
    pub ended_at: Option<Time>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoleResponse {
    SpecCheck,
    Author,
    Reviewer,
    Releaser,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunEndResponse {
    /// The agent gave an outcome.
    Finished,
    BudgetSpent,
    Cancelled,
    /// The engine stopped with no outcome.
    Crashed,
    /// It died with fournil.
    Interrupted,
}

/// A run, with what only its own page shows.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunResponse {
    #[serde(flatten)]
    pub summary: RunSummaryResponse,
    /// The commit it started from, which holds the skills it loaded.
    pub base_commit: String,
    pub session: Option<String>,
}

/// One step of a run's session, as its engine recorded it. Everything in it was written by
/// an agent or read by one: show it as untrusted text, never as markup.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptEntryResponse {
    /// Its position in the transcript, from 0.
    pub index: u64,
    pub kind: TranscriptEntryKind,
    /// The tool's name, for `tool_call` and `tool_result`.
    pub tool: Option<String>,
    /// What shows by default: the message, or what the tool was called on.
    pub text: String,
    /// What shows on demand: a tool's input or output.
    pub detail: Option<String>,
    pub at: Option<Time>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptEntryKind {
    /// What fournil sent the agent.
    Input,
    /// What the agent wrote.
    Agent,
    ToolCall,
    ToolResult,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunsQuery {
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub ticket_id: Option<String>,
    pub milestone_title: Option<String>,
    /// `true` for the runs still going, `false` for those that ended.
    pub active: Option<bool>,
    /// The runs started at or after it.
    pub since: Option<Time>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunPath {
    pub run_id: String,
}

impl RoleResponse {
    pub fn parse(role: &str) -> Option<Self> {
        match role {
            "spec_check" => Some(Self::SpecCheck),
            "author" => Some(Self::Author),
            "reviewer" => Some(Self::Reviewer),
            "releaser" => Some(Self::Releaser),
            _ => None,
        }
    }
}

fn end(end: &str) -> Option<RunEndResponse> {
    match end {
        "finished" => Some(RunEndResponse::Finished),
        "budget_spent" => Some(RunEndResponse::BudgetSpent),
        "cancelled" => Some(RunEndResponse::Cancelled),
        "crashed" => Some(RunEndResponse::Crashed),
        "interrupted" => Some(RunEndResponse::Interrupted),
        _ => None,
    }
}

/// The run as the API shows it, `None` for a role this version does not know.
fn summary(run: &Run) -> Option<RunSummaryResponse> {
    Some(RunSummaryResponse {
        id: run.id.clone(),
        ticket_id: run.ticket.as_ref().map(ticket_id),
        release_version: run.release_version.clone(),
        repository_id: repository_id(run.repository.as_ref()?),
        role: RoleResponse::parse(&run.role)?,
        model: run.model.clone().unwrap_or_default(),
        end: run.ended.as_ref().and_then(|e| end(&e.end)),
        outcome: run.ended.as_ref().and_then(|e| e.outcome.clone()),
        resumed: run.resumed_session.is_some(),
        cost: Spent::of([run]).into(),
        started_at: Time(run.started_at),
        ended_at: run.ended.as_ref().and_then(|e| e.ended_at).map(Time),
    })
}

/// The run, if the caller can read its repository.
pub fn visible(state: &AppState, viewer: &Viewer, run_id: &str) -> Result<Run, ApiError> {
    state
        .with_view(viewer, |view| view.runs().find(|r| r.id == run_id).cloned())
        .ok_or_else(|| ApiError::NotFound(format!("run {run_id}")))
}

async fn list_runs(
    State(state): State<AppState>,
    viewer: Viewer,
    Query(query): Query<RunsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<RunSummaryResponse>>, ApiError> {
    page.validate()?;
    let repositories = list(query.repository_id.as_deref());
    let answer = state.with_view(&viewer, |view| {
        let mut runs: Vec<_> =
            view.runs()
                .filter(|run| {
                    let Some(repo) = &run.repository else {
                        return false;
                    };
                    query
                        .project_name
                        .as_ref()
                        .is_none_or(|n| view.project_of(repo).is_some_and(|p| p.name == *n))
                        && repositories
                            .as_ref()
                            .is_none_or(|r| r.contains(repository_id(repo).as_str()))
                        && query.ticket_id.as_ref().is_none_or(|t| {
                            run.ticket.as_ref().is_some_and(|rt| ticket_id(rt) == *t)
                        })
                        && query
                            .milestone_title
                            .as_ref()
                            .is_none_or(|m| view.milestone_of_run(run) == Some(m.as_str()))
                        && query.active.is_none_or(|a| a == run.is_active())
                        && query.since.is_none_or(|since| run.started_at >= since.0)
                        && RoleResponse::parse(&run.role).is_some()
                })
                .collect();
        runs.sort_by(|a, b| (b.started_at, &b.id).cmp(&(a.started_at, &a.id)));
        page.page(runs, |run| summary(run).expect("filtered on a known role"))
    });
    Ok(Json(answer))
}

/// The run, if the caller may see what its agent wrote; else not found, whatever the reason.
pub async fn with_work(state: &AppState, viewer: &Viewer, run_id: &str) -> Result<Run, ApiError> {
    let run = visible(state, viewer, run_id)?;
    if !viewer.reads_everything() {
        state
            .learn_mirrors([run.id.clone()], jiff::Timestamp::now())
            .await;
    }
    let shown = state.with_view(viewer, |view| {
        run.repository
            .as_ref()
            .is_some_and(|target| view.shows_work(&run.id, target))
    });
    if shown || viewer.reads_everything() {
        Ok(run)
    } else {
        tracing::debug!(run = run.id, "the caller may not see the run's work");
        Err(ApiError::NotFound(format!("transcript of run {run_id}")))
    }
}

async fn get_run(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(path): Path<RunPath>,
) -> Result<Json<RunResponse>, ApiError> {
    let run = visible(&state, &viewer, &path.run_id)?;
    let summary =
        summary(&run).ok_or_else(|| ApiError::NotFound(format!("run {}", path.run_id)))?;
    let manifest = state.manifest(&run.id).await;
    Ok(Json(RunResponse {
        summary,
        base_commit: run
            .base
            .clone()
            .or_else(|| manifest.as_ref().map(|m| m.base.0.clone()))
            .unwrap_or_default(),
        session: manifest
            .and_then(|m| m.session)
            .map(|s| s.0)
            .or(run.resumed_session),
    }))
}

/// Where the run's transcript is, once its engine named the session.
pub async fn transcript_path(state: &AppState, run: &str) -> Option<std::path::PathBuf> {
    let session = state.manifest(run).await?.session?;
    let engine = match state.artifacts().engine_state_path(&RunId(run.to_owned())) {
        Ok(engine) => engine,
        Err(error) => {
            tracing::warn!(run, %error, "no engine state for the run");
            return None;
        }
    };
    let located =
        tokio::task::spawn_blocking(move || transcript::locate(&engine, &session.0)).await;
    match located {
        Ok(Ok(path)) => path,
        Ok(Err(error)) => {
            tracing::warn!(run, %error, "cannot look for the run's transcript");
            None
        }
        Err(error) => {
            tracing::warn!(run, %error, "looking for the run's transcript failed");
            None
        }
    }
}

async fn get_transcript(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(path): Path<RunPath>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<TranscriptEntryResponse>>, ApiError> {
    page.validate()?;
    let run = with_work(&state, &viewer, &path.run_id).await?;
    let Some(file) = transcript_path(&state, &run.id).await else {
        tracing::debug!(run = run.id, "the run has no transcript");
        return Ok(Json(page.page(Vec::new(), |e| e)));
    };
    tracing::debug!(run = run.id, path = %file.display(), "reading a transcript");
    let entries = tokio::task::spawn_blocking(move || TranscriptFile::new(file).read_new())
        .await
        .map_err(|error| {
            tracing::warn!(run = run.id, %error, "reading the transcript failed");
            ApiError::NotFound(format!("transcript of run {}", run.id))
        })?
        .map_err(|error| {
            tracing::warn!(run = run.id, %error, "cannot read the transcript");
            ApiError::NotFound(format!("transcript of run {}", run.id))
        })?;
    Ok(Json(page.page(entries, |e| e)))
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/runs",
            get_with(list_runs, |op| {
                read(
                    op.tag(TAG_RUNS)
                        .summary("List the runs")
                        .description("The latest started first."),
                )
            }),
        )
        .api_route(
            "/runs/{runId}",
            get_with(get_run, |op| read(op.tag(TAG_RUNS).summary("Read a run"))),
        )
        .api_route(
            "/runs/{runId}/transcript",
            get_with(get_transcript, |op| {
                read(
                    op.tag(TAG_RUNS)
                        .summary("Read a run's transcript")
                        .description(
                            "Oldest first. The entries a running session adds come through \
                             `GET /updates?runId=`. Not found unless the caller reads every \
                             repository the run's agent could read.",
                        ),
                )
            }),
        )
}
