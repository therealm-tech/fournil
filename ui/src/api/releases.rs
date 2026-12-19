use aide::axum::ApiRouter;
use aide::axum::routing::get_with;
use std::borrow::Cow;

use axum::Json;
use axum::extract::{Query, State};
use domain::release::Version;
use domain::repo::RepoRef;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use super::shared::{CostResponse, Page, PageQuery, Time};
use super::{TAG_RELEASES, read};
use crate::access::Seat;
use crate::error::ApiError;
use crate::index::{NoteSource, RELEASER, ReleaseHistory, Run};
use crate::state::AppState;
use crate::view::{Spent, View, list, repository_id};

/// The release of one repository's closed milestone: a release pull request a person merges,
/// then a tag on its merge commit and the forge's release.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseResponse {
    pub repository_id: String,
    pub version: String,
    pub state: ReleaseStateResponse,
    /// Once opened.
    pub pull_request: Option<ReleasePullRequestResponse>,
    /// The release note, in Markdown: the one in the release pull request until it merges,
    /// with a person's edits, then the published one. Written from pull request titles an
    /// agent or a person wrote: render it as untrusted Markdown. Absent for a viewer.
    pub notes: Option<String>,
    /// How the note the release pull request opened with was written, when fournil recorded
    /// it.
    pub note_source: Option<ReleaseNoteSourceResponse>,
    /// Why the releaser's note was set aside, when `noteSource` is `titles`. Absent for a
    /// viewer.
    pub note_reason: Option<String>,
    /// The forge's release, once published.
    pub url: Option<String>,
    pub published_at: Option<Time>,
    /// Why it cannot go on, when `stuck`. Absent for a viewer.
    pub reason: Option<String>,
    /// What the runs of its milestone's tickets spent in this repository.
    pub cost: CostResponse,
    /// What its `releaser` runs spent making the release commit and the note.
    pub releaser_cost: CostResponse,
    /// Its `releaser` runs, the latest first.
    pub releaser_run_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseStateResponse {
    /// The release commit is being made.
    Preparing,
    /// The release pull request waits for a person to merge it.
    AwaitingMerge,
    Published,
    /// It cannot go on until a person acts.
    Stuck,
}

impl ReleaseStateResponse {
    fn as_str(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::AwaitingMerge => "awaiting_merge",
            Self::Published => "published",
            Self::Stuck => "stuck",
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseNoteSourceResponse {
    /// The releaser's note, checked against the release's pull requests.
    Releaser,
    /// The releaser's note did not check out: the pull requests by title instead.
    Titles,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePullRequestResponse {
    pub number: u64,
    pub url: String,
    pub opened_at: Time,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleasesQuery {
    pub project_name: Option<String>,
    /// Comma-separated repository ids.
    pub repository_id: Option<String>,
    pub version: Option<String>,
    /// Comma-separated states, as `state` writes them.
    pub state: Option<String>,
}

/// A release the log, inside the workspace's stays, or the forge of a repository it holds
/// knows of.
struct Found<'a> {
    repo: RepoRef,
    version: String,
    history: Option<Cow<'a, ReleaseHistory>>,
}

fn milestone_closed(view: &View<'_>, repo: &RepoRef, version: &str) -> bool {
    view.live(repo).is_some_and(|forge| {
        forge
            .milestones(repo)
            .iter()
            .any(|m| m.title == version && !m.open)
    })
}

/// Why it was last reported stuck, unless its release pull request opened since, or the report
/// is about a milestone that is still open.
fn stuck<'f>(view: &View<'_>, found: &'f Found<'_>) -> Option<&'f str> {
    let history = found.history.as_deref()?;
    let (reason, at) = history.stuck.as_ref()?;
    let since_opening = history
        .pull_request
        .as_ref()
        .is_none_or(|pr| *at >= pr.opened_at);
    let about_a_release =
        history.pull_request.is_some() || milestone_closed(view, &found.repo, &found.version);
    (since_opening && about_a_release).then_some(reason.as_str())
}

fn state(view: &View<'_>, found: &Found<'_>) -> ReleaseStateResponse {
    let history = found.history.as_deref();
    let published = history.is_some_and(|h| h.published.is_some())
        || view
            .live(&found.repo)
            .and_then(|f| f.published(&found.repo, &found.version))
            .is_some();
    if published {
        ReleaseStateResponse::Published
    } else if stuck(view, found).is_some() {
        ReleaseStateResponse::Stuck
    } else if history.is_some_and(|h| h.pull_request.is_some()) {
        ReleaseStateResponse::AwaitingMerge
    } else {
        ReleaseStateResponse::Preparing
    }
}

/// Every release the workspace reads: those the log names a step of inside its stays, and the
/// closed milestones of the repositories it holds above the latest version the forge published.
fn releases<'a>(view: &View<'a>) -> Vec<Found<'a>> {
    let mut found: Vec<_> = view
        .index
        .releases()
        .filter_map(|((repo, version), _)| {
            Some(Found {
                repo: repo.clone(),
                version: version.clone(),
                history: Some(view.release(repo, version)?),
            })
        })
        .filter(|f| {
            f.history
                .as_deref()
                .is_some_and(|h| h.published.is_some() || h.pull_request.is_some())
                || stuck(view, f).is_some()
        })
        .collect();
    for config in view.held() {
        let repo = config.repo();
        let Some(forge) = view.live(&repo) else {
            continue;
        };
        if !forge.releases_read(&repo) {
            continue;
        }
        let released = forge.released(view.index, &repo);
        for milestone in forge.milestones(&repo).iter().filter(|m| !m.open) {
            let Ok(version) = milestone.title.parse::<Version>() else {
                continue;
            };
            let known = found
                .iter()
                .any(|f| f.repo == repo && f.version == milestone.title);
            if known || released.as_ref().is_some_and(|r| version <= *r) {
                continue;
            }
            found.push(Found {
                repo: repo.clone(),
                version: milestone.title.clone(),
                history: view.release(&repo, &milestone.title),
            });
        }
    }
    found
}

fn answer(view: &View<'_>, found: &Found<'_>) -> ReleaseResponse {
    let state = state(view, found);
    let history = found.history.as_deref();
    let pull_request = history.and_then(|h| h.pull_request.as_ref());
    let logged = history.and_then(|h| h.published.as_ref());
    let forge = view.live(&found.repo);
    let published = forge.and_then(|f| f.published(&found.repo, &found.version));
    let notes = match state {
        ReleaseStateResponse::Published => published.map(|p| p.notes.clone()),
        ReleaseStateResponse::AwaitingMerge => forge
            .and_then(|f| f.release_note(&found.repo, &found.version))
            .map(str::to_owned),
        ReleaseStateResponse::Preparing | ReleaseStateResponse::Stuck => None,
    };
    let in_repo = |run: &&Run| run.repository.as_ref() == Some(&found.repo);
    let tickets = view.runs().filter(in_repo).filter(|r| {
        r.ticket.is_some() && view.milestone_of_run(r).as_deref() == Some(found.version.as_str())
    });
    let mut releaser: Vec<_> = view
        .runs()
        .filter(in_repo)
        .filter(|r| {
            r.role == RELEASER && r.release_version.as_deref() == Some(found.version.as_str())
        })
        .collect();
    releaser.sort_by(|a, b| (b.started_at, &b.id).cmp(&(a.started_at, &a.id)));
    ReleaseResponse {
        repository_id: repository_id(&found.repo),
        version: found.version.clone(),
        state,
        pull_request: pull_request.map(|pr| ReleasePullRequestResponse {
            number: pr.number,
            url: pr.url.clone(),
            opened_at: Time(pr.opened_at),
        }),
        notes: notes.filter(|_| view.reads_agents),
        note_source: pull_request
            .and_then(|pr| pr.note.as_ref())
            .map(|note| match note {
                NoteSource::Releaser => ReleaseNoteSourceResponse::Releaser,
                NoteSource::Titles(_) => ReleaseNoteSourceResponse::Titles,
            }),
        note_reason: pull_request
            .and_then(|pr| match &pr.note {
                Some(NoteSource::Titles(reason)) => reason.clone(),
                _ => None,
            })
            .filter(|_| view.reads_agents),
        url: logged
            .map(|p| p.url.clone())
            .or_else(|| published.map(|p| p.url.clone())),
        published_at: logged
            .map(|p| p.at)
            .or_else(|| published.and_then(|p| p.published_at))
            .map(Time),
        reason: (state == ReleaseStateResponse::Stuck && view.reads_agents)
            .then(|| stuck(view, found).map(str::to_owned))
            .flatten(),
        cost: Spent::of(tickets).into(),
        releaser_cost: Spent::of(releaser.iter().copied()).into(),
        releaser_run_ids: releaser.iter().map(|r| r.id.clone()).collect(),
    }
}

/// The highest version first, then by repository.
fn order(a: &ReleaseResponse, b: &ReleaseResponse) -> std::cmp::Ordering {
    let version = |r: &ReleaseResponse| r.version.parse::<Version>().ok();
    version(b)
        .cmp(&version(a))
        .then_with(|| a.repository_id.cmp(&b.repository_id))
}

async fn list_releases(
    State(state): State<AppState>,
    seat: Seat,
    Query(query): Query<ReleasesQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<ReleaseResponse>>, ApiError> {
    page.validate()?;
    let repositories = list(query.repository_id.as_deref());
    let states = list(query.state.as_deref());
    let answer = state.with_view(&seat, |view| {
        let mut releases: Vec<_> = releases(view)
            .iter()
            .filter(|f| {
                query
                    .project_name
                    .as_ref()
                    .is_none_or(|n| view.project_of(&f.repo).is_some_and(|p| p.name == *n))
                    && repositories
                        .as_ref()
                        .is_none_or(|r| r.contains(repository_id(&f.repo).as_str()))
                    && query.version.as_ref().is_none_or(|v| *v == f.version)
            })
            .map(|f| answer(view, f))
            .filter(|r| states.as_ref().is_none_or(|s| s.contains(r.state.as_str())))
            .collect();
        releases.sort_by(order);
        page.page(releases, |r| r)
    });
    Ok(Json(answer))
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new().api_route(
        "/releases",
        get_with(list_releases, |op| {
            read(
                op.tag(TAG_RELEASES)
                    .summary("List the releases")
                    .description(
                        "The highest version first. A release shows once fournil recorded a \
                         step of it, or once its milestone is closed above the latest version \
                         the forge published.",
                    ),
            )
        }),
    )
}
