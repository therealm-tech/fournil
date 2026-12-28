//! The queue of what the scheduler asks of the publishers. The scheduler files a command and
//! reads its report at a later tick; the publishers each work on one ticket's oldest command.

#[cfg(test)]
mod tests;

use std::future::Future;
use std::time::Duration;

use domain::command::{Answer, Command, Report};
use domain::event::Cause;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::ticket::{IssueNumber, TicketId};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::time::{Instant, MissedTickBehavior};
use uuid::Uuid;

use crate::accounts::{StoreError, StoreResult};
use crate::storable;
use crate::wakeups::Wakeups;

const FILED: &str = "fournil_publisher_commands";
const REPORTED: &str = "fournil_publisher_reports";

/// How often a publisher shows it still works on its command, which also tells it that the
/// database gave the command to another one.
const HOLD: Duration = Duration::from_secs(5);

/// Ends the transaction of a publisher that stopped showing it, whose machine died without
/// closing the connection.
const LET_GO: &str = "SET LOCAL idle_in_transaction_session_timeout = '30s'";

/// The most bytes a report may hold: a larger one would be refused with the row it goes to.
const MAX_REPORT: usize = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("the publisher failed: {0}")]
struct Failed(String);

/// The queue, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Commands {
    pool: PgPool,
}

#[derive(sqlx::FromRow)]
struct FoundRow {
    report: Option<Value>,
    failure: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ClaimedRow {
    id: i64,
    workspace_id: Uuid,
    forge: String,
    repository_path: String,
    issue: i64,
    command: Value,
    cause: Value,
    urgent: bool,
}

impl Commands {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// What `command` gave, filed when `ticket` has no such command yet. One another workspace
    /// asked gives nothing, and holds this one back until it is withdrawn. `urgent` has the puller
    /// read the forges again as soon as it is done.
    ///
    /// # Errors
    ///
    /// The database's, or why the command failed.
    pub async fn ask(
        &self,
        workspace: Uuid,
        ticket: &TicketId,
        command: &Command,
        cause: &Cause,
        urgent: bool,
    ) -> PortResult<Answer> {
        let key = command.key();
        let issue = issue(ticket)?;
        let found: Option<FoundRow> = sqlx::query_as(include_str!("../queries/commands/find.sql"))
            .bind(&ticket.repo.forge.0)
            .bind(&ticket.repo.path)
            .bind(issue)
            .bind(&key)
            .bind(workspace)
            .fetch_optional(&self.pool)
            .await
            .map_err(unavailable)?;
        match found {
            Some(FoundRow {
                report: Some(report),
                ..
            }) => {
                let report = serde_json::from_value(report).map_err(other)?;
                return Ok(Answer::Done(report));
            }
            Some(FoundRow {
                failure: Some(failure),
                ..
            }) => return Err(other(Failed(failure))),
            Some(_) => return Ok(Answer::Waiting),
            None => {}
        }
        let filed = sqlx::query(include_str!("../queries/commands/file.sql"))
            .bind(&ticket.repo.forge.0)
            .bind(&ticket.repo.path)
            .bind(issue)
            .bind(&key)
            .bind(workspace)
            .bind(storable(serde_json::to_value(command).map_err(other)?))
            .bind(serde_json::to_value(cause).map_err(other)?)
            .bind(urgent)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        tracing::debug!(%ticket, key, filed = filed.rows_affected(), "command filed");
        self.notify(include_str!("../queries/commands/notify_filed.sql"))
            .await;
        Ok(Answer::Waiting)
    }

    /// Deletes the commands of `ticket` but those of `keep`. One under way ends all the same.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn settle(&self, ticket: &TicketId, keep: &[Command]) -> PortResult<()> {
        let keep: Vec<_> = keep.iter().map(Command::key).collect();
        let deleted = sqlx::query(include_str!("../queries/commands/settle.sql"))
            .bind(&ticket.repo.forge.0)
            .bind(&ticket.repo.path)
            .bind(issue(ticket)?)
            .bind(&keep)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        tracing::debug!(%ticket, deleted = deleted.rows_affected(), kept = keep.len(), "commands settled");
        Ok(())
    }

    /// The tickets with a command, done or not, each with the workspace that asked.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn tickets(&self) -> PortResult<Vec<(Uuid, TicketId)>> {
        let rows: Vec<(Uuid, String, String, i64)> =
            sqlx::query_as(include_str!("../queries/commands/tickets.sql"))
                .fetch_all(&self.pool)
                .await
                .map_err(unavailable)?;
        rows.into_iter()
            .map(|(workspace, forge, path, issue)| Ok((workspace, ticket(&forge, &path, issue)?)))
            .collect()
    }

    /// The oldest command no publisher works on, among each ticket's oldest: one ticket never has
    /// two under way. It is this publisher's until the claim is finished or dropped. None is of a
    /// repository of `busy`.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn claim(&self, busy: &[RepoRef]) -> StoreResult<Option<Claim>> {
        let (forges, paths): (Vec<_>, Vec<_>) = busy
            .iter()
            .map(|repo| (repo.forge.0.clone(), repo.path.clone()))
            .unzip();
        loop {
            let mut tx = self.pool.begin().await?;
            let row: Option<ClaimedRow> =
                sqlx::query_as(include_str!("../queries/commands/claim.sql"))
                    .bind(&forges)
                    .bind(&paths)
                    .fetch_optional(&mut *tx)
                    .await?;
            let Some(row) = row else { return Ok(None) };
            sqlx::query(LET_GO).execute(&mut *tx).await?;
            match read(&row) {
                Ok((ticket, command, cause)) => {
                    return Ok(Some(Claim {
                        queue: self.clone(),
                        tx,
                        id: row.id,
                        urgent: row.urgent,
                        workspace: row.workspace_id,
                        ticket,
                        command,
                        cause,
                    }));
                }
                Err(error) => {
                    tracing::warn!(id = row.id, %error, "this build cannot read the command");
                    let error = format!("this build cannot read the command: {error}");
                    finish(&mut tx, row.id, None, Some(error)).await?;
                    tx.commit().await?;
                }
            }
        }
    }

    /// Listens for the commands filed from now on.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn filed(&self) -> StoreResult<Wakeups> {
        Ok(Wakeups::listen(&self.pool, FILED).await?)
    }

    /// Listens for the reports of the urgent commands done from now on.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn reported(&self) -> StoreResult<Wakeups> {
        Ok(Wakeups::listen(&self.pool, REPORTED).await?)
    }

    /// Wakes who listens, once what they are to read is committed: they look by themselves too,
    /// only later.
    async fn notify(&self, statement: &'static str) {
        if let Err(error) = sqlx::query(statement).execute(&self.pool).await {
            tracing::warn!(%error, "cannot wake who waits for the publisher's queue");
        }
    }
}

/// A command one publisher works on, its row locked for as long.
#[derive(Debug)]
pub struct Claim {
    queue: Commands,
    tx: Transaction<'static, Postgres>,
    id: i64,
    urgent: bool,
    /// The one that asked.
    pub workspace: Uuid,
    pub ticket: TicketId,
    pub command: Command,
    pub cause: Cause,
}

impl Claim {
    /// What `work` gives, or `None` once the row is no longer this publisher's: the work is
    /// dropped then, since another one may have started it again.
    pub async fn hold<T>(&mut self, work: impl Future<Output = T>) -> Option<T> {
        tokio::pin!(work);
        let mut signs = tokio::time::interval_at(Instant::now() + HOLD, HOLD);
        signs.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            // The work goes no further while the row may be another's: a process that was
            // suspended finds out before it takes one more step.
            tokio::select! {
                biased;
                _ = signs.tick() => {}
                done = &mut work => return Some(done),
            }
            let shown = tokio::time::timeout(HOLD, sqlx::query("SELECT 1").execute(&mut *self.tx));
            if !matches!(shown.await, Ok(Ok(_))) {
                tracing::warn!(ticket = %self.ticket, key = self.command.key(), "lost the database, leaving the command to another publisher");
                return None;
            }
        }
    }

    /// Stores what the command gave, or why it failed, for the scheduler.
    ///
    /// # Errors
    ///
    /// The database's: the command is then done again.
    pub async fn finish(mut self, outcome: Result<Report, String>) -> StoreResult<()> {
        let (report, error) = match outcome.and_then(|report| stored(&report)) {
            Ok(report) => (Some(report), None),
            Err(error) => (None, Some(error.replace('\0', "\u{FFFD}"))),
        };
        let done = report.is_some();
        finish(&mut self.tx, self.id, report, error).await?;
        self.tx.commit().await?;
        // Not after a failure: the scheduler files the command again at each pass, and a forge
        // that is down would have the passes follow one another.
        if self.urgent && done {
            self.queue
                .notify(include_str!("../queries/commands/notify_reported.sql"))
                .await;
        }
        Ok(())
    }
}

async fn finish(
    tx: &mut Transaction<'static, Postgres>,
    id: i64,
    report: Option<Value>,
    error: Option<String>,
) -> Result<(), sqlx::Error> {
    sqlx::query(include_str!("../queries/commands/finish.sql"))
        .bind(id)
        .bind(report)
        .bind(error)
        .execute(&mut **tx)
        .await
        .map(drop)
}

fn read(row: &ClaimedRow) -> PortResult<(TicketId, Command, Cause)> {
    Ok((
        ticket(&row.forge, &row.repository_path, row.issue)?,
        Command::deserialize(&row.command).map_err(other)?,
        Cause::deserialize(&row.cause).map_err(other)?,
    ))
}

fn stored(report: &Report) -> Result<Value, String> {
    let report = serde_json::to_value(report).map_err(|error| error.to_string())?;
    let size = crate::size(&report).map_err(|error| error.to_string())?;
    if size > MAX_REPORT {
        return Err(format!(
            "the change takes {size} bytes to describe, over the {MAX_REPORT} the queue holds"
        ));
    }
    Ok(storable(report))
}

fn issue(ticket: &TicketId) -> PortResult<i64> {
    i64::try_from(ticket.issue.0).map_err(other)
}

fn ticket(forge: &str, path: &str, issue: i64) -> PortResult<TicketId> {
    Ok(TicketId {
        repo: RepoRef::new(forge, path),
        issue: IssueNumber(u64::try_from(issue).map_err(other)?),
    })
}

fn unavailable(error: sqlx::Error) -> PortError {
    PortError::Transient(Box::new(StoreError::from(error)))
}

fn other(error: impl std::error::Error + Send + Sync + 'static) -> PortError {
    PortError::Other(Box::new(error))
}
