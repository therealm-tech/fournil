use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use std::borrow::Cow;
use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query, State};
use domain::budget::Unit;
use jiff::tz::TimeZone;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{CostResponse, Page, PageQuery, Time};
use super::{TAG_COSTS, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::index::Run;
use crate::state::AppState;
use crate::view::{Spent, View, list, repository_id, ticket_id};

/// What the matching runs spent, for one value of `groupBy`.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostGroupResponse {
    /// The day as `YYYY-MM-DD` in UTC, or the id or name of the ticket, milestone, repository
    /// or project.
    pub key: String,
    pub cost: CostResponse,
    pub runs: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CostGrouping {
    Day,
    Ticket,
    Milestone,
    Repository,
    Project,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostsQuery {
    pub group_by: CostGrouping,
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub milestone_title: Option<String>,
    pub ticket_id: Option<String>,
    /// The runs started at or after it.
    pub since: Option<Time>,
    /// The runs started before it.
    pub until: Option<Time>,
}

/// The group a run counts in, `None` when it has no value for the grouping.
fn key(view: &View<'_>, run: &Run, grouping: &CostGrouping) -> Option<String> {
    match grouping {
        CostGrouping::Day => Some(TimeZone::UTC.to_datetime(run.started_at).date().to_string()),
        CostGrouping::Ticket => run.ticket.as_ref().map(ticket_id),
        CostGrouping::Milestone => view.milestone_of_run(run).map(Cow::into_owned),
        CostGrouping::Repository => run.repository.as_ref().map(repository_id),
        CostGrouping::Project => run
            .repository
            .as_ref()
            .and_then(|r| view.project_of(r))
            .map(|p| p.name.clone()),
    }
}

async fn list_costs(
    State(state): State<AppState>,
    seat: Seat,
    Query(query): Query<CostsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<CostGroupResponse>>, ApiError> {
    page.validate()?;
    let repositories = list(query.repository_id.as_deref());
    let answer = state.with_view(&seat, |view| {
        let mut groups: HashMap<String, Spent> = HashMap::new();
        for run in view.runs() {
            let Some(repo) = &run.repository else {
                continue;
            };
            let kept = query
                .project_name
                .as_ref()
                .is_none_or(|n| view.project_of(repo).is_some_and(|p| p.name == *n))
                && repositories
                    .as_ref()
                    .is_none_or(|r| r.contains(repository_id(repo).as_str()))
                && query
                    .milestone_title
                    .as_ref()
                    .is_none_or(|m| view.milestone_of_run(run).as_deref() == Some(m.as_str()))
                && query
                    .ticket_id
                    .as_ref()
                    .is_none_or(|t| run.ticket.as_ref().is_some_and(|rt| ticket_id(rt) == *t))
                && query.since.is_none_or(|since| run.started_at >= since.0)
                && query.until.is_none_or(|until| run.started_at < until.0);
            if !kept {
                continue;
            }
            if let Some(key) = key(view, run, &query.group_by) {
                groups.entry(key).or_default().add(run);
            }
        }
        let mut groups: Vec<_> = groups.into_iter().collect();
        if let CostGrouping::Day = query.group_by {
            groups.sort_by(|a, b| b.0.cmp(&a.0));
        } else {
            let unit = view.budgets.defaults.as_ref().map_or(Unit::Usd, |b| b.unit);
            groups.sort_by(|a, b| {
                b.1.in_unit(unit)
                    .total_cmp(&a.1.in_unit(unit))
                    .then_with(|| a.0.cmp(&b.0))
            });
        }
        page.page(groups, |(key, spent)| CostGroupResponse {
            key,
            cost: spent.into(),
            runs: spent.runs,
        })
    });
    Ok(Json(answer))
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new().api_route(
        "/costs",
        get_with(list_costs, |op| {
            read(
                op.tag(TAG_COSTS)
                    .summary("Sum what runs spent")
                    .description(
                        "Days newest first; tickets, milestones, repositories and projects \
                         most expensive first.",
                    ),
            )
        }),
    )
}
