use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use domain::config::{ForgeConfig, ProjectConfig};
use domain::ports::forge::CiStatus;
use domain::release::{self, Version};
use domain::repo::{ForgeKind, RepoRef};
use domain::ticket::Milestone;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{AmountResponse, CostResponse, Page, PageQuery, Time};
use super::{TAG_MILESTONES, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::state::AppState;
use crate::view::{Spent, Standing, View, repository_id};

/// The milestones of one title across the repositories of a project.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneResponse {
    /// The version it releases.
    pub title: String,
    pub project_name: String,
    pub state: MilestoneStateResponse,
    pub repositories: Vec<MilestoneRepositoryResponse>,
    pub tickets: MilestoneTicketsResponse,
    /// What its tickets' runs spent.
    pub cost: CostResponse,
    /// The per-milestone cap, in the budgets' unit.
    pub limit: Option<AmountResponse>,
    /// Every run of its tickets, retries included.
    pub runs: u32,
    /// Its tickets that waited on a person at some point.
    pub tickets_needing_a_person: u32,
    /// When the first run of one of its tickets started.
    pub started_at: Option<Time>,
    /// When its last repository closed it.
    pub closed_at: Option<Time>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneStateResponse {
    /// Open in at least one repository.
    Open,
    /// Closed in every repository.
    Closed,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneTicketsResponse {
    pub open: u32,
    pub merged: u32,
    pub total: u32,
}

/// The milestone in one repository.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneRepositoryResponse {
    pub repository_id: String,
    pub url: String,
    pub open: bool,
    pub open_tickets: u32,
    pub closed_tickets: u32,
    /// While it is the open milestone fournil works on, the one of the lowest version: what
    /// stands between it and its release.
    pub next_release: Option<ReleaseReadinessResponse>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseReadinessResponse {
    /// When on, fournil closes the milestone itself once every check passes; otherwise a
    /// person closes it.
    pub auto_release: bool,
    pub checks: Vec<ReleaseCheckResponse>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCheckResponse {
    pub check: ReleaseCheck,
    pub passed: bool,
    /// What it waits on, such as the open tickets or the time left of the grace delay.
    pub detail: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseCheck {
    ClosedTicket,
    NoOpenTicket,
    DefaultBranchGreen,
    GraceElapsed,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestonesQuery {
    /// `open` or `closed`.
    pub state: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MilestonePath {
    pub project_name: String,
    pub milestone_title: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMilestonesPath {
    pub project_name: String,
}

/// Where the forge shows a milestone of `repo`: its page on GitHub, its issues on GitLab,
/// whose milestone pages go by an id the port does not carry.
fn milestone_url(view: &View<'_>, repo: &RepoRef, milestone: &Milestone) -> String {
    let base = view.repository_url(repo);
    match view.config.forges.get(&repo.forge).map(ForgeConfig::kind) {
        Some(ForgeKind::Github) => format!("{base}/milestone/{}", milestone.id),
        _ => format!(
            "{base}/-/issues?milestone_title={}",
            encode(&milestone.title)
        ),
    }
}

/// Percent-encodes everything but the unreserved characters of RFC 3986.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// "45 s", "14 min", "3 h", "2 d".
fn span(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds.div_ceil(60)),
        3600..172_800 => format!("{} h", seconds.div_ceil(3600)),
        _ => format!("{} d", seconds.div_ceil(86_400)),
    }
}

/// What stands between `milestone`, the active one of `repo`, and its release, by the rules
/// `fournil run` closes it on. The grace delay counts from the poll that first found it
/// complete, as `fournil run` counts it from its own tick.
fn readiness(
    view: &View<'_>,
    repo: &RepoRef,
    milestone: &Milestone,
) -> Option<ReleaseReadinessResponse> {
    let (_, active) = release::active(view.forge.milestones(repo))?;
    if active.id != milestone.id {
        return None;
    }
    let auto_release = view.config.repository(repo)?.auto_release.clone();
    let check = |check, passed, detail: Option<String>| ReleaseCheckResponse {
        check,
        passed,
        detail,
    };
    let ci = view.forge.default_ci(repo);
    let mut checks = vec![
        check(
            ReleaseCheck::ClosedTicket,
            milestone.closed_issues > 0,
            Some(format!("{} closed", milestone.closed_issues)),
        ),
        check(
            ReleaseCheck::NoOpenTicket,
            milestone.open_issues == 0,
            (milestone.open_issues > 0).then(|| format!("{} open", milestone.open_issues)),
        ),
        check(
            ReleaseCheck::DefaultBranchGreen,
            matches!(ci, Some(CiStatus::Green | CiStatus::None)),
            match ci {
                None => Some("not read yet".to_owned()),
                Some(CiStatus::None) => Some("no CI".to_owned()),
                Some(CiStatus::Green) => None,
                Some(CiStatus::Pending { .. }) => Some("pending".to_owned()),
                Some(CiStatus::Red) => Some("red".to_owned()),
            },
        ),
    ];
    if auto_release.enabled {
        let waited = view
            .forge
            .complete_since(repo, milestone.id)
            .map(|since| view.now.duration_since(since).unsigned_abs());
        let left = waited.map(|w| auto_release.grace.saturating_sub(w));
        checks.push(check(
            ReleaseCheck::GraceElapsed,
            left.is_some_and(|l| l.is_zero()),
            match left {
                None => Some(span(auto_release.grace)),
                Some(left) if left.is_zero() => None,
                Some(left) => Some(format!("{} left", span(left))),
            },
        ));
    }
    Some(ReleaseReadinessResponse {
        auto_release: auto_release.enabled,
        checks,
    })
}

/// The titles of the milestones of `project` the forge lists in a repository the caller can
/// read.
fn titles<'a>(view: &View<'a>, project: &'a ProjectConfig) -> BTreeSet<&'a str> {
    crate::view::repositories_of(project)
        .flat_map(|repo| {
            view.forge
                .milestones(&repo)
                .iter()
                .map(|m| m.title.as_str())
        })
        .collect()
}

fn milestone(view: &View<'_>, project: &ProjectConfig, title: &str) -> Option<MilestoneResponse> {
    let repositories: Vec<_> = crate::view::repositories_of(project)
        .filter_map(|repo| {
            let milestone = view
                .forge
                .milestones(&repo)
                .iter()
                .find(|m| m.title == title)?;
            Some((repo, milestone))
        })
        .collect();
    if repositories.is_empty() {
        return None;
    }
    let open = repositories.iter().any(|(_, m)| m.open);
    let in_project = |repo: &RepoRef| project.manages(repo);
    let tickets: Vec<_> = view
        .tickets()
        .into_iter()
        .filter(|t| in_project(&t.repo) && view.milestone_of(t) == Some(title))
        .collect();
    let standings: Vec<_> = tickets.iter().map(|t| (*t, view.standing(t))).collect();
    let runs: Vec<_> = view
        .runs()
        .filter(|r| {
            r.ticket.is_some()
                && r.repository.as_ref().is_some_and(in_project)
                && view.milestone_of_run(r) == Some(title)
        })
        .collect();
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let closed_at = (!open)
        .then(|| {
            repositories
                .iter()
                .filter_map(|(repo, _)| view.index.milestone_closed_at(repo, title))
                .max()
        })
        .flatten();
    Some(MilestoneResponse {
        title: title.to_owned(),
        project_name: project.name.clone(),
        state: if open {
            MilestoneStateResponse::Open
        } else {
            MilestoneStateResponse::Closed
        },
        repositories: repositories
            .iter()
            .map(|(repo, m)| MilestoneRepositoryResponse {
                repository_id: repository_id(repo),
                url: milestone_url(view, repo, m),
                open: m.open,
                open_tickets: m.open_issues,
                closed_tickets: m.closed_issues,
                next_release: readiness(view, repo, m),
            })
            .collect(),
        tickets: MilestoneTicketsResponse {
            open: count(standings.iter().filter(|(_, s)| !s.is_over()).count()),
            merged: count(
                standings
                    .iter()
                    .filter(|(_, s)| *s == Standing::Merged)
                    .count(),
            ),
            total: count(standings.len()),
        },
        cost: Spent::of(runs.iter().copied()).into(),
        limit: view.config.budgets.per_milestone.map(Into::into),
        runs: count(runs.len()),
        tickets_needing_a_person: count(
            standings
                .iter()
                .filter(|(t, s)| {
                    s.needs_a_person() || view.history(t).is_some_and(|h| h.needed_a_person)
                })
                .count(),
        ),
        started_at: runs.iter().map(|r| r.started_at).min().map(Time),
        closed_at: closed_at.map(Time),
    })
}

/// Open ones first, then by version, highest first; a title that is not a version last.
fn order(a: &MilestoneResponse, b: &MilestoneResponse) -> Ordering {
    let open = |m: &MilestoneResponse| matches!(m.state, MilestoneStateResponse::Open);
    let version = |m: &MilestoneResponse| m.title.parse::<Version>().ok();
    open(b)
        .cmp(&open(a))
        .then_with(|| match (version(a), version(b)) {
            (Some(a), Some(b)) => b.cmp(&a),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => a.title.cmp(&b.title),
        })
}

fn project<'a>(view: &View<'a>, name: &str) -> Result<&'a ProjectConfig, ApiError> {
    view.config
        .projects
        .iter()
        .find(|p| p.name == name && crate::view::repositories_of(p).next().is_some())
        .ok_or_else(|| ApiError::NotFound(format!("project {name}")))
}

async fn list_milestones(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<ProjectMilestonesPath>,
    Query(query): Query<MilestonesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<MilestoneResponse>>, ApiError> {
    page.validate()?;
    let open = match query.state.as_deref() {
        None => None,
        Some("open") => Some(true),
        Some("closed") => Some(false),
        Some(other) => {
            return Err(ApiError::BadRequest(format!(
                "unknown milestone state `{other}`"
            )));
        }
    };
    state.with_view(&seat, |view| {
        let project = project(view, &path.project_name)?;
        let mut milestones: Vec<_> = titles(view, project)
            .into_iter()
            .filter_map(|title| milestone(view, project, title))
            .filter(|m| open.is_none_or(|o| o == matches!(m.state, MilestoneStateResponse::Open)))
            .collect();
        milestones.sort_by(order);
        Ok(Json(page.page(milestones, |m| m)))
    })
}

async fn get_milestone(
    State(state): State<AppState>,
    seat: Seat,
    Path(path): Path<MilestonePath>,
) -> Result<Json<MilestoneResponse>, ApiError> {
    state.with_view(&seat, |view| {
        let project = project(view, &path.project_name)?;
        milestone(view, project, &path.milestone_title)
            .map(Json)
            .ok_or_else(|| ApiError::NotFound(format!("milestone {}", path.milestone_title)))
    })
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/projects/{projectName}/milestones",
            get_with(list_milestones, |op| {
                read(
                    op.tag(TAG_MILESTONES)
                        .summary("List a project's milestones")
                        .description("Open ones first, then by version, highest first."),
                )
            }),
        )
        .api_route(
            "/projects/{projectName}/milestones/{milestoneTitle}",
            get_with(get_milestone, |op| {
                read(op.tag(TAG_MILESTONES).summary("Read a milestone"))
            }),
        )
}
