//! The runs the scheduler asks of the runners: a start is a row that one runner claims, a cancel a
//! mark on it. The scheduler reads there which runs go, and deletes a row once it has read how the
//! run ended.

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::event::{Cause, RunStarted};
use domain::ports::runner::{FiledRun, Stopping};
use domain::ports::{PortError, PortResult, runner};
use domain::repo::RepoRef;
use domain::run::{RunId, RunSpec};
use domain::secret::Secret;
use domain::ticket::{IssueNumber, TicketId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::postgres::PgConnection;
use sqlx::types::time::OffsetDateTime;
use sqlx::{ConnectOptions, PgPool};
use uuid::Uuid;

use crate::accounts::{StoreError, StoreResult, timestamp};
use crate::credentials::{CredentialError, OpeningKey, RunBinding, Sealed, SealingKey};
use crate::storable;
use crate::wakeups::Wakeups;

const CHANGED: &str = "fournil_runs";

/// How often a runner shows it still follows its runs.
pub const BEAT: Duration = Duration::from_secs(5);

/// How long a runner may be silent on a run before the run is ended without it, and before the
/// gateway refuses its calls.
pub const PATIENCE: Duration = Duration::from_secs(30);

/// How long a run may wait for a runner before it looks like none can claim it.
pub const OVERDUE: Duration = Duration::from_mins(5);

#[derive(Debug, thiserror::Error)]
enum SpecError {
    #[error(transparent)]
    Sealed(#[from] CredentialError),
    #[error("cannot read what the run starts from")]
    Json(#[from] serde_json::Error),
    #[error("{found} credentials for the {expected} the run takes")]
    Secrets { expected: usize, found: usize },
}

/// The runs, which the scheduler asks for as [`SealedRuns`] and a runner claims as [`HeldRuns`].
#[derive(Debug, Clone)]
pub struct Runs {
    pool: PgPool,
}

/// The runs, as one runner reaches them: it claims those sealed to its key, and changes none that
/// another claimed.
#[derive(Debug, Clone)]
pub struct HeldRuns {
    pool: PgPool,
    /// For the renewals alone: they wait behind no other work of the process, which would stop
    /// runs that go well. Not a pool: it would keep its one place for a connection that no longer
    /// answers, until TCP gives up on it.
    renewals: Arc<Mutex<Option<PgConnection>>>,
    key: OpeningKey,
    runner: Uuid,
}

/// A run its runner still holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRun {
    pub run: RunId,
    /// `false` once it was asked to stop.
    pub wanted: bool,
    /// Whether its lease was: something else may hold its row at that moment.
    pub renewed: bool,
}

/// The runs, as the scheduler asks for them: what each needs is sealed to the runners' key.
#[derive(Debug, Clone)]
pub struct SealedRuns {
    runs: Runs,
    key: SealingKey,
}

#[derive(sqlx::FromRow)]
struct FiledRow {
    run_id: String,
    workspace_id: Uuid,
    quota_holder: Uuid,
    forge: String,
    repository_path: String,
    issue: i64,
    filed_at: OffsetDateTime,
    announcement: Value,
    cause: Value,
    started_at: Option<OffsetDateTime>,
    announced: bool,
    ended: bool,
    failure: Option<String>,
    /// `None` for a run not asked to stop.
    stopping: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ClaimedRow {
    run_id: String,
    workspace_id: Uuid,
    forge: String,
    repository_path: String,
    issue: i64,
    recipient: Vec<u8>,
    encapsulated_key: Vec<u8>,
    ciphertext: Vec<u8>,
}

/// What is sealed: the spec, and apart the credentials its serialized form leaves out.
#[derive(Serialize)]
struct Written<'a> {
    spec: &'a RunSpec,
    secrets: Vec<&'a str>,
}

#[derive(Deserialize)]
struct Read {
    spec: RunSpec,
    secrets: Vec<String>,
}

impl Runs {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The runs, asked of the runners that hold the private key of `key`.
    #[must_use]
    pub fn sealed_to(&self, key: SealingKey) -> SealedRuns {
        SealedRuns {
            runs: self.clone(),
            key,
        }
    }

    /// The runs, as a new runner that holds the private key `key`, alone or shared with others.
    #[must_use]
    pub fn held_with(&self, key: OpeningKey) -> HeldRuns {
        HeldRuns {
            pool: self.pool.clone(),
            renewals: Arc::default(),
            key,
            runner: Uuid::now_v7(),
        }
    }

    /// Wakes the runners, which look by themselves too, only later.
    async fn notify(&self) {
        let statement = include_str!("../queries/runs/notify.sql");
        if let Err(error) = sqlx::query(statement).execute(&self.pool).await {
            tracing::warn!(%error, "cannot wake the runners");
        }
    }
}

impl HeldRuns {
    /// The oldest run asked of the runners of this key that none has claimed, those of the
    /// workspaces `but_of` left aside, and those of the workspaces `after` taken last, in that
    /// order. It is this runner's alone from then on, as long as it renews it, and what it starts
    /// from is erased from the database.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn claim(&self, but_of: &[Uuid], after: &[Uuid]) -> StoreResult<Option<RunSpec>> {
        loop {
            let mut tx = self.pool.begin().await?;
            let row: Option<ClaimedRow> = sqlx::query_as(include_str!("../queries/runs/claim.sql"))
                .bind(self.key.sealing_key().to_bytes())
                .bind(but_of)
                .bind(after)
                .fetch_optional(&mut *tx)
                .await?;
            let Some(row) = row else { return Ok(None) };
            sqlx::query(include_str!("../queries/runs/claimed.sql"))
                .bind(&row.run_id)
                .bind(self.runner)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            let run = RunId(row.run_id.clone());
            match open(&self.key, row) {
                Ok(spec) => {
                    tracing::debug!(%run, runner = %self.runner, "run claimed");
                    return Ok(Some(spec));
                }
                Err(error) => {
                    tracing::warn!(%run, %error, "cannot open what the run starts from");
                    self.ended(
                        &run,
                        Some(&format!("cannot open what it starts from: {error}")),
                    )
                    .await?;
                }
            }
        }
    }

    /// Shows that this runner still follows `runs`, and returns those it holds: it is to stop the
    /// others, which were ended without it.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn renew(&self, runs: &[RunId]) -> StoreResult<Vec<HeldRun>> {
        // Put back once it has answered: one that failed, or was not waited for, is closed.
        let kept = self.renewals().take();
        let mut connection = match kept {
            Some(connection) => connection,
            None => crate::limited_options(&self.pool, BEAT).connect().await?,
        };
        let held: Vec<(String, bool, bool)> =
            sqlx::query_as(include_str!("../queries/runs/renew.sql"))
                .bind(ids(runs))
                .bind(self.runner)
                .fetch_all(&mut connection)
                .await?;
        *self.renewals() = Some(connection);
        Ok(held
            .into_iter()
            .map(|(run, wanted, renewed)| HeldRun {
                run: RunId(run),
                wanted,
                renewed,
            })
            .collect())
    }

    fn renewals(&self) -> std::sync::MutexGuard<'_, Option<PgConnection>> {
        self.renewals.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records that the engine of `run` runs.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn started(&self, run: &RunId) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/runs/started.sql"))
            .bind(&run.0)
            .bind(self.runner)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Records that `run` is over, or why it never started.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn ended(&self, run: &RunId, failure: Option<&str>) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/runs/ended.sql"))
            .bind(&run.0)
            .bind(self.runner)
            .bind(failure.map(|failure| failure.replace('\0', "\u{FFFD}")))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Those of `runs` that a runner holds, this one or another.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn live(&self, runs: &[RunId]) -> StoreResult<Vec<RunId>> {
        let live: Vec<String> = sqlx::query_scalar(include_str!("../queries/runs/live.sql"))
            .bind(ids(runs))
            .fetch_all(&self.pool)
            .await?;
        Ok(live.into_iter().map(RunId).collect())
    }

    /// Listens for the runs asked for or cancelled from now on.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn changed(&self) -> StoreResult<Wakeups> {
        Ok(Wakeups::listen(&self.pool, CHANGED).await?)
    }
}

fn ids(runs: &[RunId]) -> Vec<&str> {
    runs.iter().map(|run| run.0.as_str()).collect()
}

impl SealedRuns {
    async fn stop(&self, run: &RunId, connection_lost: bool) -> PortResult<()> {
        sqlx::query(include_str!("../queries/runs/cancel.sql"))
            .bind(&run.0)
            .bind(connection_lost)
            .execute(&self.runs.pool)
            .await
            .map_err(unavailable)?;
        self.runs.notify().await;
        Ok(())
    }

    /// How many runs have waited for a runner of this key for more than [`OVERDUE`].
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn overdue(&self) -> StoreResult<i64> {
        Ok(
            sqlx::query_scalar(include_str!("../queries/runs/overdue.sql"))
                .bind(self.key.to_bytes())
                .bind(OVERDUE.as_secs_f64())
                .fetch_one(&self.runs.pool)
                .await?,
        )
    }

    /// Ends the runs nobody follows, which only the holder of the instance lock may do: those a
    /// runner claimed and has been silent on for [`PATIENCE`], and those no runner of this key can
    /// claim.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn end_abandoned(&self) -> StoreResult<()> {
        let abandoned = sqlx::query(include_str!("../queries/runs/end_abandoned.sql"))
            .bind(self.key.to_bytes())
            .bind(PATIENCE.as_secs_f64())
            .execute(&self.runs.pool)
            .await?
            .rows_affected();
        if abandoned > 0 {
            tracing::warn!(runs = abandoned, "ended the runs no runner follows");
        }
        Ok(())
    }
}

impl SealedRuns {
    /// Asks for the end of the runs whose engine has run for longer than their quota lets it:
    /// the exception of the user it counts in, `default` without one. Only the holder of the
    /// instance lock may do it. Returns the runs it stops.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn time_out(&self, default: Duration) -> StoreResult<Vec<RunId>> {
        let stopped: Vec<String> = sqlx::query_scalar(include_str!("../queries/runs/time_out.sql"))
            .bind(default.as_secs_f64())
            .fetch_all(&self.runs.pool)
            .await?;
        if !stopped.is_empty() {
            self.runs.notify().await;
        }
        Ok(stopped.into_iter().map(RunId).collect())
    }
}

impl runner::Runs for SealedRuns {
    async fn start(
        &self,
        spec: &RunSpec,
        announcement: &RunStarted,
        cause: &Cause,
    ) -> PortResult<()> {
        let issue = i64::try_from(spec.ticket.issue.0).map_err(other)?;
        let repo = &spec.ticket.repo;
        let binding = RunBinding {
            run: &spec.run.0,
            workspace: spec.charge.workspace,
            forge: &repo.forge.0,
            path: &repo.path,
            issue,
        };
        let sealed = seal(&self.key, binding, spec).map_err(other)?;
        sqlx::query(include_str!("../queries/runs/file.sql"))
            .bind(&spec.run.0)
            .bind(spec.charge.workspace)
            .bind(&repo.forge.0)
            .bind(&repo.path)
            .bind(issue)
            .bind(sealed.recipient)
            .bind(sealed.encapsulated_key)
            .bind(sealed.ciphertext)
            .bind(storable(serde_json::to_value(announcement).map_err(other)?))
            .bind(serde_json::to_value(cause).map_err(other)?)
            .execute(&self.runs.pool)
            .await
            .map_err(unavailable)?;
        self.runs.notify().await;
        Ok(())
    }

    async fn cancel(&self, run: &RunId) -> PortResult<()> {
        self.stop(run, false).await
    }

    async fn disconnect(&self, run: &RunId) -> PortResult<()> {
        self.stop(run, true).await
    }

    async fn list(&self) -> PortResult<Vec<FiledRun>> {
        let rows: Vec<FiledRow> = sqlx::query_as(include_str!("../queries/runs/list.sql"))
            .fetch_all(&self.runs.pool)
            .await
            .map_err(unavailable)?;
        rows.into_iter().map(filed).collect()
    }

    async fn announced(&self, run: &RunId) -> PortResult<()> {
        sqlx::query(include_str!("../queries/runs/announced.sql"))
            .bind(&run.0)
            .execute(&self.runs.pool)
            .await
            .map(drop)
            .map_err(unavailable)
    }

    async fn forget(&self, run: &RunId) -> PortResult<()> {
        sqlx::query(include_str!("../queries/runs/forget.sql"))
            .bind(&run.0)
            .execute(&self.runs.pool)
            .await
            .map(drop)
            .map_err(unavailable)
    }
}

fn seal(key: &SealingKey, binding: RunBinding<'_>, spec: &RunSpec) -> Result<Sealed, SpecError> {
    let mut held = spec.clone();
    let secrets = held.secrets_mut();
    let written = Written {
        spec,
        secrets: secrets.iter().map(|secret| secret.expose()).collect(),
    };
    let text = Secret::new(serde_json::to_string(&written)?);
    Ok(key.seal_run(binding, &text)?)
}

fn open(key: &OpeningKey, row: ClaimedRow) -> Result<RunSpec, SpecError> {
    let binding = RunBinding {
        run: &row.run_id,
        workspace: row.workspace_id,
        forge: &row.forge,
        path: &row.repository_path,
        issue: row.issue,
    };
    let sealed = Sealed {
        recipient: row.recipient,
        encapsulated_key: row.encapsulated_key,
        ciphertext: row.ciphertext,
    };
    let text = key.open_run(binding, &sealed)?;
    let Read { mut spec, secrets } = serde_json::from_str(text.expose())?;
    let places = spec.secrets_mut();
    if places.len() != secrets.len() {
        return Err(SpecError::Secrets {
            expected: places.len(),
            found: secrets.len(),
        });
    }
    for (place, secret) in places.into_iter().zip(secrets) {
        *place = Secret::new(secret);
    }
    Ok(spec)
}

fn filed(row: FiledRow) -> PortResult<FiledRun> {
    let announcement = serde_json::from_value(row.announcement)
        .and_then(|started| Ok((started, serde_json::from_value(row.cause)?)))
        .inspect_err(
            |error| tracing::warn!(run = row.run_id, %error, "cannot read what announces the run"),
        )
        .ok();
    Ok(FiledRun {
        run: RunId(row.run_id),
        workspace: row.workspace_id,
        quota_holder: row.quota_holder,
        ticket: TicketId {
            repo: RepoRef::new(&row.forge, &row.repository_path),
            issue: IssueNumber(u64::try_from(row.issue).map_err(other)?),
        },
        filed_at: timestamp(row.filed_at),
        announcement,
        started_at: row.started_at.map(timestamp),
        announced: row.announced,
        ended: row.ended,
        failure: row.failure,
        stopping: row.stopping.map(|why| match why.as_str() {
            "timed_out" => Stopping::TimedOut,
            "connection_lost" => Stopping::ConnectionLost,
            _ => Stopping::Cancelled,
        }),
    })
}

fn unavailable(error: sqlx::Error) -> PortError {
    PortError::Transient(Box::new(StoreError::from(error)))
}

fn other(error: impl std::error::Error + Send + Sync + 'static) -> PortError {
    PortError::Other(Box::new(error))
}
