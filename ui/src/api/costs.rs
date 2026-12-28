use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query, State};
use jiff::tz::TimeZone;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use validator::Validate;

use super::shared::{CostResponse, Page, PageQuery, Time};
use super::tickets::DEFAULTS;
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
    /// The day as `YYYY-MM-DD` in UTC, or the id or name of the ticket, repository,
    /// project or profile, `defaults` for the workspace defaults.
    pub key: String,
    pub cost: CostResponse,
    pub runs: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CostGrouping {
    Day,
    Ticket,
    Repository,
    /// By project id. A run counts in every project of its repository, so the groups may add up
    /// to more than what was spent.
    Project,
    /// The profile a run counts against, `defaults` for the workspace defaults.
    Profile,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostsQuery {
    pub group_by: CostGrouping,
    pub project_id: Option<Uuid>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub ticket_id: Option<String>,
    /// The runs started at or after it.
    pub since: Option<Time>,
    /// The runs started before it.
    pub until: Option<Time>,
}

/// The groups a run counts in: every project of its repository, one group at most otherwise.
fn keys(view: &View<'_>, run: &Run, grouping: &CostGrouping) -> Vec<String> {
    let key = match grouping {
        CostGrouping::Day => Some(TimeZone::UTC.to_datetime(run.started_at).date().to_string()),
        CostGrouping::Ticket => run.ticket.as_ref().map(ticket_id),
        CostGrouping::Repository => run.repository.as_ref().map(repository_id),
        CostGrouping::Project => {
            let projects = run.repository.iter().flat_map(|r| view.projects_of(r));
            return projects.map(|project| project.id.to_string()).collect();
        }
        CostGrouping::Profile => Some(run.profile.as_deref().unwrap_or(DEFAULTS).to_owned()),
    };
    key.into_iter().collect()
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
        if let CostGrouping::Profile = query.group_by {
            let profiles = view.budgets.profiles.keys().cloned();
            let defaults = view.budgets.defaults.iter().map(|_| DEFAULTS.to_owned());
            groups.extend(
                profiles
                    .chain(defaults)
                    .map(|name| (name, Spent::default())),
            );
        }
        for run in view.runs() {
            let Some(repo) = &run.repository else {
                continue;
            };
            let kept = view.within(repo, query.project_id)
                && repositories
                    .as_ref()
                    .is_none_or(|r| r.contains(repository_id(repo).as_str()))
                && query
                    .ticket_id
                    .as_ref()
                    .is_none_or(|t| run.ticket.as_ref().is_some_and(|rt| ticket_id(rt) == *t))
                && query.since.is_none_or(|since| run.started_at >= since.0)
                && query.until.is_none_or(|until| run.started_at < until.0);
            if !kept {
                continue;
            }
            for key in keys(view, run, &query.group_by) {
                groups.entry(key).or_default().add(run);
            }
        }
        let mut groups: Vec<_> = groups.into_iter().collect();
        if let CostGrouping::Day = query.group_by {
            groups.sort_by(|a, b| b.0.cmp(&a.0));
        } else {
            groups.sort_by(|a, b| {
                b.1.usd
                    .total_cmp(&a.1.usd)
                    .then_with(|| b.1.tokens.cmp(&a.1.tokens))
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
                        "Days newest first; tickets, repositories, projects and \
                         profiles most expensive first, those with no price by their tokens. Every profile \
                         is listed, those that spent nothing too.",
                    ),
            )
        }),
    )
}
