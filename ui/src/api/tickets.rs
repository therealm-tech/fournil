mod creation;

use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use domain::observation::{CiRecord, PullRequestRecord};
use domain::ports::forge::PullRequestState;
use domain::ticket::{TicketId, TicketState};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use validator::Validate;

use super::shared::{AttemptsResponse, CostResponse, Page, PageQuery, Time};
use super::{TAG_TICKETS, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::{
    Spent, Standing, Terms, View, attempts, list, parse_ticket_id, repository_id, ticket_id,
};

/// A ticket: one issue of one repository, and its pull request. Its state comes from the
/// forge while the workspace holds the repository; its history, runs and costs from fournil's
/// event log, inside the workspace's stays. Of a repository the workspace no longer holds, it
/// is the log alone, as it stood when the workspace detached it.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketSummaryResponse {
    /// Opaque; percent-encode it as one path segment.
    pub id: String,
    pub repository_id: String,
    pub issue: u64,
    /// Absent when neither the forge, since the UI started, nor a run of the ticket gave it.
    pub title: Option<String>,
    pub url: String,
    pub state: TicketStateResponse,
    /// When it entered its state.
    pub since: Option<Time>,
    pub pull_request: Option<PullRequestResponse>,
    pub attempts: AttemptsResponse,
    pub cost: CostResponse,
    /// The profile the ticket counts against: the one its
    /// `fournil::profile::<name>` label names while it is tracked, the one its latest run
    /// counted against once it is not; `null` for the workspace defaults.
    pub profile_name: Option<String>,
    /// The dollars the ticket may spend, which `cost` counts against: those its profile's budget,
    /// or the defaults', gives a ticket; `null` for no limit.
    pub budget_usd: Option<f64>,
    pub active_run_id: Option<String>,
    /// When `fournil::ready` was last applied; `null` once the forge no longer tracks it.
    pub ready_at: Option<Time>,
    /// The most urgent of its repository's priority labels it carries; `null` with none, and once
    /// the forge no longer tracks it.
    pub priority: Option<PriorityResponse>,
    /// The tickets it depends on, from `Depends-on:` and the forge's own links.
    pub depends_on: Vec<String>,
    /// Those of `dependsOn` that are not merged.
    pub waits_on: Vec<String>,
    /// Set while a person must act, which they do on the forge.
    pub attention: Option<AttentionResponse>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PriorityResponse {
    pub label: String,
    /// Its place among its repository's priority labels, 1 for the most urgent.
    pub rank: usize,
}

/// The `fournil::<state>` label of an open issue, or how a ticket left fournil.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TicketStateResponse {
    Ready,
    SpecCheck,
    WaitingUser,
    Blocked,
    Queued,
    Running,
    Publishing,
    Ci,
    Review,
    Merging,
    AwaitingMerge,
    NeedsHuman,
    /// Its pull request merged.
    Merged,
    /// Closed without a merge.
    Closed,
    /// Open, its label removed by a person.
    Untracked,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestResponse {
    pub number: u64,
    pub url: String,
    pub state: PullRequestStateResponse,
    pub ci: CiResponse,
    pub auto_merge: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestStateResponse {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CiResponse {
    /// The repository runs no CI on the pull request's head.
    None,
    Pending,
    Green,
    Red,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AttentionResponse {
    pub reason: AttentionReason,
    /// The agent's questions, for `questions`.
    pub questions: Vec<String>,
    /// Why fournil stopped, or why the pull request waits for a person.
    pub detail: Option<String>,
    /// The code of what moved the ticket to its state, as `ticket.moved` events write it.
    pub trigger: Option<String>,
    pub since: Time,
    /// When fournil recalls the questions on the issue, for `questions`.
    pub reminder_at: Option<Time>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttentionReason {
    /// `waiting-user`: an agent asked; a maintainer answers on the issue.
    Questions,
    /// `needs-human`: fournil gave up; a person sets `ready` again.
    Stopped,
    /// `awaiting-merge`: approved, but fournil does not merge it; a person does.
    ToMerge,
    /// `blocked` for longer than `timing.stuck_after`: a person moves what it waits on.
    Stuck,
}

/// A ticket, with what only its own page shows.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketResponse {
    #[serde(flatten)]
    pub summary: TicketSummaryResponse,
    /// The tickets that wait on it.
    pub blocks: Vec<String>,
    /// `fournil/<issue>`, once pushed.
    pub branch: Option<String>,
    /// The commit its latest author run started from.
    pub base_commit: Option<String>,
    /// Who last set it `ready`.
    pub ready_by: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketsQuery {
    pub project_id: Option<Uuid>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    /// Comma-separated states, as `state` writes them.
    pub state: Option<String>,
    /// Only the tickets waiting on a person.
    pub attention: Option<bool>,
    /// Comma-separated profile names, as `profileName` writes them; `defaults` for the tickets
    /// on the workspace defaults.
    pub profile_name: Option<String>,
    /// Only the tickets that entered their state then or later.
    pub since: Option<Time>,
    /// Matches part of the title, or the issue number.
    pub q: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketPath {
    pub ticket_id: String,
}

impl From<Standing> for TicketStateResponse {
    fn from(standing: Standing) -> Self {
        match standing {
            Standing::Tracked(state) => match state {
                TicketState::Ready => Self::Ready,
                TicketState::SpecCheck => Self::SpecCheck,
                TicketState::WaitingUser => Self::WaitingUser,
                TicketState::Blocked => Self::Blocked,
                TicketState::Queued => Self::Queued,
                TicketState::Running => Self::Running,
                TicketState::Publishing => Self::Publishing,
                TicketState::Ci => Self::Ci,
                TicketState::Review => Self::Review,
                TicketState::Merging => Self::Merging,
                TicketState::AwaitingMerge => Self::AwaitingMerge,
                TicketState::NeedsHuman => Self::NeedsHuman,
            },
            Standing::Merged => Self::Merged,
            Standing::Closed => Self::Closed,
            Standing::Untracked => Self::Untracked,
        }
    }
}

fn pull_request(pr: &PullRequestRecord) -> PullRequestResponse {
    PullRequestResponse {
        number: pr.number,
        url: pr.url.clone(),
        state: match pr.state {
            PullRequestState::Open => PullRequestStateResponse::Open,
            PullRequestState::Merged => PullRequestStateResponse::Merged,
            PullRequestState::Closed => PullRequestStateResponse::Closed,
        },
        ci: match pr.ci {
            CiRecord::None => CiResponse::None,
            CiRecord::Pending => CiResponse::Pending,
            CiRecord::Green => CiResponse::Green,
            CiRecord::Red => CiResponse::Red,
        },
        auto_merge: pr.auto_merge,
    }
}

/// The next reminder of unanswered questions: every reminder interval after they were posted.
fn reminder_after(
    posted: jiff::Timestamp,
    interval: Duration,
    now: jiff::Timestamp,
) -> Option<Time> {
    let interval = jiff::SignedDuration::try_from(interval).ok()?;
    if interval.is_zero() {
        return None;
    }
    let mut at = posted.checked_add(interval).ok()?;
    while at <= now {
        at = at.checked_add(interval).ok()?;
    }
    Some(Time(at))
}

fn attention(
    view: &View<'_>,
    ticket: &TicketId,
    standing: Standing,
    since: Option<jiff::Timestamp>,
) -> Option<AttentionResponse> {
    let history = view.history(ticket);
    let history = history.as_deref();
    let since = since
        .or_else(|| history.and_then(|h| h.last_event_at))
        .unwrap_or(view.now);
    let trigger = history
        .and_then(|h| h.state.as_ref())
        .filter(|change| change.to.as_deref() == Some(standing.as_str()))
        .and_then(|change| change.trigger.clone());
    if let Some(stuck) = view.stuck(ticket, standing) {
        return Some(AttentionResponse {
            reason: AttentionReason::Stuck,
            questions: Vec::new(),
            detail: None,
            trigger,
            since: Time(stuck.reported_at),
            reminder_at: None,
        });
    }
    match standing {
        Standing::Tracked(TicketState::WaitingUser) => {
            let questions = history.and_then(|h| h.questions.as_ref());
            Some(AttentionResponse {
                reason: AttentionReason::Questions,
                questions: questions
                    .filter(|_| view.reads_agents)
                    .map_or_default(|q| q.0.clone()),
                detail: None,
                trigger,
                since: Time(since),
                reminder_at: questions.and_then(|q| {
                    reminder_after(q.1, view.config.timing.reminder_interval, view.now)
                }),
            })
        }
        Standing::Tracked(TicketState::NeedsHuman) => Some(AttentionResponse {
            reason: AttentionReason::Stopped,
            questions: Vec::new(),
            detail: history
                .filter(|_| view.reads_agents)
                .and_then(|h| h.escalation.clone()),
            trigger,
            since: Time(since),
            reminder_at: None,
        }),
        Standing::Tracked(TicketState::AwaitingMerge) => Some(AttentionResponse {
            reason: AttentionReason::ToMerge,
            questions: Vec::new(),
            detail: None,
            trigger,
            since: Time(since),
            reminder_at: None,
        }),
        _ => None,
    }
}

fn priority(view: &View<'_>, ticket: &TicketId, labels: &[String]) -> Option<PriorityResponse> {
    let settings = &view.scope.attachment(&ticket.repo)?.settings;
    let rank = settings.priority(labels)?;
    Some(PriorityResponse {
        label: settings.priority_labels[rank].clone(),
        rank: rank + 1,
    })
}

fn summary(view: &View<'_>, ticket: &TicketId) -> TicketSummaryResponse {
    let standing = view.standing(ticket);
    let since = view.since(ticket, standing);
    let runs = view.current_runs_of(ticket);
    let forge = view.live(ticket);
    let issue = forge.and_then(|f| f.issue(ticket));
    let terms = view.terms_of(ticket);
    TicketSummaryResponse {
        id: ticket_id(ticket),
        repository_id: repository_id(&ticket.repo),
        issue: ticket.issue.0,
        title: view.title_of(ticket).map(Cow::into_owned),
        url: ticket.web_url(),
        state: standing.into(),
        since: since.map(Time),
        pull_request: forge.and_then(|f| f.pull_request(ticket)).map(pull_request),
        attempts: AttemptsResponse {
            used: attempts(&runs),
            limit: terms.map(|t| t.attempts.get()),
        },
        cost: Spent::of(runs.iter().copied()).into(),
        profile_name: view.profile_of(ticket).map(str::to_owned),
        budget_usd: terms.and_then(Terms::per_ticket_usd),
        active_run_id: view
            .runs_of(ticket)
            .into_iter()
            .rev()
            .find(|r| r.is_active())
            .map(|r| r.id.clone()),
        ready_at: issue.and_then(|i| i.ready_at).map(Time),
        priority: issue.and_then(|i| priority(view, ticket, &i.labels)),
        waits_on: view.waits_on(ticket).map(ticket_id).collect(),
        depends_on: issue.map_or_default(|i| i.depends_on.iter().map(ticket_id).collect()),
        attention: attention(view, ticket, standing, since),
    }
}

/// The `profileName` filter's name for the workspace defaults, which no profile takes.
pub const DEFAULTS: &str = "defaults";

fn parse_states(filter: Option<&str>) -> Result<Option<BTreeSet<&str>>, ApiError> {
    let Some(states) = list(filter) else {
        return Ok(None);
    };
    let known = |s: &str| {
        matches!(s, "merged" | "closed" | "untracked") || s.parse::<TicketState>().is_ok()
    };
    match states.iter().find(|s| !known(s)) {
        Some(unknown) => Err(ApiError::BadRequest(format!("unknown state `{unknown}`"))),
        None => Ok(Some(states)),
    }
}

async fn list_tickets(
    State(state): State<AppState>,
    seat: Seat,
    Query(query): Query<TicketsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<TicketSummaryResponse>>, ApiError> {
    page.validate()?;
    let states = parse_states(query.state.as_deref())?;
    let repositories = list(query.repository_id.as_deref());
    let profiles = list(query.profile_name.as_deref());
    let needle = query.q.as_deref().map(str::to_lowercase);
    let answer = state.with_view(&seat, |view| {
        let mut tickets: Vec<_> = view
            .tickets()
            .into_iter()
            .filter_map(|ticket| {
                if !view.within(&ticket.repo, query.project_id)
                    || repositories
                        .as_ref()
                        .is_some_and(|r| !r.contains(repository_id(&ticket.repo).as_str()))
                {
                    return None;
                }
                let standing = view.standing(ticket);
                if states
                    .as_ref()
                    .is_some_and(|s| !s.contains(standing.as_str()))
                    || profiles
                        .as_ref()
                        .is_some_and(|p| !p.contains(view.profile_of(ticket).unwrap_or(DEFAULTS)))
                    || query
                        .attention
                        .is_some_and(|a| a != view.needs_a_person(ticket, standing))
                {
                    return None;
                }
                if let Some(needle) = &needle {
                    let title = view.title_of(ticket).unwrap_or_default().to_lowercase();
                    let number = needle.trim_start_matches('#');
                    if !title.contains(needle.as_str()) && ticket.issue.0.to_string() != number {
                        return None;
                    }
                }
                let since = view.since(ticket, standing);
                if query
                    .since
                    .is_some_and(|from| since.is_none_or(|at| at < from.0))
                {
                    return None;
                }
                let changed = since.or_else(|| view.history(ticket).and_then(|h| h.last_event_at));
                Some((changed, ticket))
            })
            .collect();
        tickets.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        page.page(tickets, |(_, ticket)| summary(view, ticket))
    });
    Ok(Json(answer))
}

async fn get_ticket(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<TicketPath>,
) -> Result<Json<TicketResponse>, ApiError> {
    let not_found = || ApiError::NotFound(format!("ticket {}", path.ticket_id));
    let ticket = parse_ticket_id(&path.ticket_id).ok_or_else(not_found)?;
    state
        .with_view(&seat, |view| {
            if !view.shows_ticket(&ticket) {
                return None;
            }
            let issue = view.live(&ticket).and_then(|f| f.issue(&ticket));
            let blocks = view
                .tracked()
                .filter(|(_, issue)| issue.depends_on.contains(&ticket))
                .map(|(blocked, _)| ticket_id(blocked))
                .collect();
            let history = view.history(&ticket);
            let history = history.as_deref();
            Some(TicketResponse {
                summary: summary(view, &ticket),
                blocks,
                branch: history.and_then(|h| h.branch.clone()),
                base_commit: view
                    .runs_of(&ticket)
                    .into_iter()
                    .rev()
                    .find(|r| r.role == "author")
                    .and_then(|r| r.base.clone()),
                ready_by: issue.and_then(|i| i.ready_by.clone()),
            })
        })
        .map(Json)
        .ok_or_else(not_found)
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/tickets",
            get_with(list_tickets, |op| {
                read(
                    op.tag(TAG_TICKETS)
                        .summary("List the tickets")
                        .description("The latest to change state first."),
                )
            })
            .post_with(creation::create_ticket, creation::describe),
        )
        .api_route(
            "/tickets/{ticketId}",
            get_with(get_ticket, |op| {
                read(op.tag(TAG_TICKETS).summary("Read a ticket").description(
                    "Its history is `GET /events?ticketId=`, its runs `GET /runs?ticketId=`.",
                ))
            }),
        )
}
