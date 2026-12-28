//! What the forges last said of each ticket: the puller keeps it after each pass, and
//! the web UI reads it instead of the forges.

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

use domain::observation::{CiRecord, PullRequestRecord, TicketRecord, Tracked};
use domain::ports::forge::PullRequestState;
use domain::repo::RepoRef;
use domain::ticket::{DependencyStatus, IssueNumber, TicketId};
use jiff::Timestamp;
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;

use crate::accounts::{StoreResult, offset, timestamp};
use crate::pullers::Share;

/// A ticket's record, and when the pass that read it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observed {
    pub at: Timestamp,
    pub record: TicketRecord,
}

#[derive(sqlx::FromRow)]
struct ObservationRow {
    forge: String,
    repository_path: String,
    issue: i64,
    title: String,
    observed_at: OffsetDateTime,
    ticket_state: Option<String>,
    ready_by: Option<String>,
    ready_at: Option<OffsetDateTime>,
    depends_on: Vec<String>,
    profile_names: Vec<String>,
    labels: Vec<String>,
    issue_status: Option<String>,
    pull_request: Option<i64>,
    pull_request_url: Option<String>,
    pull_request_state: Option<String>,
    pull_request_ci: Option<String>,
    pull_request_auto_merge: Option<bool>,
}

impl ObservationRow {
    /// `None` for a value no build writes.
    fn observed(self) -> Option<Observed> {
        let ticket = TicketId {
            repo: RepoRef::new(&self.forge, &self.repository_path),
            issue: IssueNumber(self.issue.try_into().ok()?),
        };
        let tracked = match self.ticket_state {
            Some(state) => Some(Tracked {
                state: state.parse().ok()?,
                ready_by: self.ready_by,
                ready_at: self.ready_at.map(timestamp),
                depends_on: self
                    .depends_on
                    .iter()
                    .map(|id| id.parse().ok())
                    .collect::<Option<_>>()?,
                profiles: self.profile_names,
                labels: self.labels,
            }),
            None => None,
        };
        let status = match self.issue_status {
            Some(status) => Some(status_of(&status)?),
            None => None,
        };
        let pull_request = match self.pull_request {
            Some(number) => Some(PullRequestRecord {
                number: number.try_into().ok()?,
                url: self.pull_request_url?,
                state: pull_request_state_of(&self.pull_request_state?)?,
                ci: ci_of(&self.pull_request_ci?)?,
                auto_merge: self.pull_request_auto_merge?,
            }),
            None => None,
        };
        Some(Observed {
            at: timestamp(self.observed_at),
            record: TicketRecord {
                ticket,
                title: self.title,
                tracked,
                status,
                pull_request,
            },
        })
    }
}

fn status_name(status: DependencyStatus) -> &'static str {
    match status {
        DependencyStatus::Open => "open",
        DependencyStatus::Merged => "merged",
        DependencyStatus::Closed => "closed",
        DependencyStatus::NotPlanned => "not_planned",
    }
}

fn status_of(name: &str) -> Option<DependencyStatus> {
    [
        DependencyStatus::Open,
        DependencyStatus::Merged,
        DependencyStatus::Closed,
        DependencyStatus::NotPlanned,
    ]
    .into_iter()
    .find(|status| status_name(*status) == name)
}

fn pull_request_state_name(state: PullRequestState) -> &'static str {
    match state {
        PullRequestState::Open => "open",
        PullRequestState::Merged => "merged",
        PullRequestState::Closed => "closed",
    }
}

fn pull_request_state_of(name: &str) -> Option<PullRequestState> {
    [
        PullRequestState::Open,
        PullRequestState::Merged,
        PullRequestState::Closed,
    ]
    .into_iter()
    .find(|state| pull_request_state_name(*state) == name)
}

fn ci_name(ci: CiRecord) -> &'static str {
    match ci {
        CiRecord::None => "none",
        CiRecord::Pending => "pending",
        CiRecord::Green => "green",
        CiRecord::Red => "red",
    }
}

fn ci_of(name: &str) -> Option<CiRecord> {
    [
        CiRecord::None,
        CiRecord::Pending,
        CiRecord::Green,
        CiRecord::Red,
    ]
    .into_iter()
    .find(|ci| ci_name(*ci) == name)
}

/// An issue's or a pull request's number, which no forge counts past PostgreSQL's `bigint`.
fn number(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// What a forge wrote, without the NUL that PostgreSQL's `text` refuses: one in a single title
/// would keep the whole pass out.
fn storable(text: &str) -> String {
    text.replace('\0', "\u{FFFD}")
}

/// The observations, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Observations {
    pool: PgPool,
}

impl Observations {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Among the tickets read since a workspace holds their repository, those of `tracked`, and
    /// every other whose issue or pull request is not known to be closed.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn known(&self, tracked: &[TicketId]) -> StoreResult<Vec<TicketRecord>> {
        let forges: Vec<_> = tracked.iter().map(|t| t.repo.forge.0.clone()).collect();
        let paths: Vec<_> = tracked.iter().map(|t| t.repo.path.clone()).collect();
        let issues: Vec<_> = tracked.iter().map(|t| number(t.issue.0)).collect();
        let rows =
            sqlx::query_as::<_, ObservationRow>(include_str!("../queries/observations/known.sql"))
                .bind(forges)
                .bind(paths)
                .bind(issues)
                .fetch_all(&self.pool)
                .await?;
        Ok(readable(rows).map(|observed| observed.record).collect())
    }

    /// Keeps `records` as the pass that started at `at` read them, and removes the tickets of
    /// `gone`. Those of the repositories `share` no longer holds are left out.
    ///
    /// Returns whether the puller was still one of those that share the workspaces: nothing is kept
    /// otherwise.
    ///
    /// # Errors
    ///
    /// The database's: nothing is kept then.
    pub async fn record(
        &self,
        share: &Share,
        at: Timestamp,
        records: &[TicketRecord],
        gone: &[TicketId],
    ) -> StoreResult<bool> {
        let read = records.iter().map(|record| &record.ticket).chain(gone);
        let read: BTreeSet<_> = read.map(|ticket| ticket.repo.clone()).collect();
        let read: Vec<_> = read.into_iter().collect();
        let mut tx = self.pool.begin().await?;
        let Some(mine) = share.hold(&mut tx, &read).await? else {
            return Ok(false);
        };
        let held = |ticket: &TicketId| mine.contains(&ticket.repo);
        for record in records.iter().filter(|record| held(&record.ticket)) {
            let tracked = record.tracked.as_ref();
            let pull_request = record.pull_request.as_ref();
            let depends_on: Vec<_> = tracked
                .iter()
                .flat_map(|t| &t.depends_on)
                .map(|id| storable(&id.to_string()))
                .collect();
            let profiles: Vec<_> = tracked
                .iter()
                .flat_map(|t| &t.profiles)
                .map(|name| storable(name))
                .collect();
            let labels: Vec<_> = tracked
                .iter()
                .flat_map(|t| &t.labels)
                .map(|label| storable(label))
                .collect();
            sqlx::query(include_str!("../queries/observations/record.sql"))
                .bind(&record.ticket.repo.forge.0)
                .bind(&record.ticket.repo.path)
                .bind(number(record.ticket.issue.0))
                .bind(storable(&record.title))
                .bind(offset(at))
                .bind(tracked.map(|t| t.state.as_str()))
                .bind(tracked.and_then(|t| t.ready_by.as_deref()).map(storable))
                .bind(tracked.and_then(|t| t.ready_at).map(offset))
                .bind(depends_on)
                .bind(profiles)
                .bind(record.status.map(status_name))
                .bind(pull_request.map(|pr| number(pr.number)))
                .bind(pull_request.map(|pr| storable(&pr.url)))
                .bind(pull_request.map(|pr| pull_request_state_name(pr.state)))
                .bind(pull_request.map(|pr| ci_name(pr.ci)))
                .bind(pull_request.map(|pr| pr.auto_merge))
                .bind(labels)
                .execute(&mut *tx)
                .await?;
        }
        for ticket in gone.iter().filter(|ticket| held(ticket)) {
            sqlx::query(include_str!("../queries/observations/remove.sql"))
                .bind(&ticket.repo.forge.0)
                .bind(&ticket.repo.path)
                .bind(number(ticket.issue.0))
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(include_str!("../queries/observations/keep_pass.sql"))
            .bind(offset(at))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        tracing::debug!(kept = records.len(), gone = gone.len(), "observations kept");
        Ok(true)
    }

    /// When the last pass kept started, `None` before the first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn last_pass(&self) -> StoreResult<Option<Timestamp>> {
        let at: Option<OffsetDateTime> =
            sqlx::query_scalar(include_str!("../queries/observations/last_pass.sql"))
                .fetch_optional(&self.pool)
                .await?;
        Ok(at.map(timestamp))
    }

    /// Every ticket kept, of every workspace.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn all(&self) -> StoreResult<Vec<Observed>> {
        let rows =
            sqlx::query_as::<_, ObservationRow>(include_str!("../queries/observations/all.sql"))
                .fetch_all(&self.pool)
                .await?;
        Ok(readable(rows).collect())
    }
}

fn readable(rows: Vec<ObservationRow>) -> impl Iterator<Item = Observed> {
    rows.into_iter().filter_map(|row| {
        let (forge, path, issue) = (row.forge.clone(), row.repository_path.clone(), row.issue);
        let observed = row.observed();
        if observed.is_none() {
            tracing::warn!(
                forge,
                path,
                issue,
                "skipping a ticket observation this build cannot read"
            );
        }
        observed
    })
}
