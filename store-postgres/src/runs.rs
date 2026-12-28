//! The runs the scheduler asks of the runners: a start is a row that one runner claims, a cancel a
//! mark on it. The scheduler reads there which runs go, and deletes a row once it has read how the
//! run ended.

#[cfg(test)]
mod tests;

use domain::event::{Cause, RunStarted};
use domain::ports::runner::{FiledRun, Stopping};
use domain::ports::{PortError, PortResult, runner};
use domain::repo::RepoRef;
use domain::run::{RunId, RunSpec};
use domain::secret::Secret;
use domain::ticket::{IssueNumber, TicketId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{StoreError, StoreResult, timestamp};
use crate::credentials::{CredentialError, OpeningKey, RunBinding, Sealed, SealingKey};
use crate::storable;
use crate::wakeups::Wakeups;

const CHANGED: &str = "fournil_runs";

#[derive(Debug, thiserror::Error)]
enum SpecError {
    #[error(transparent)]
    Sealed(#[from] CredentialError),
    #[error("cannot read what the run starts from")]
    Json(#[from] serde_json::Error),
    #[error("{found} credentials for the {expected} the run takes")]
    Secrets { expected: usize, found: usize },
}

/// The runs, as the runners reach them.
#[derive(Debug, Clone)]
pub struct Runs {
    pool: PgPool,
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
    connection_lost: Option<bool>,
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

    /// The oldest run asked of the runners of `key` that none has claimed, those of the workspaces
    /// `but_of` left aside, and those of the workspaces `after` taken last, in that order. It is this runner's alone from then on, and what it starts from is erased from the database.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn claim(
        &self,
        key: &OpeningKey,
        but_of: &[Uuid],
        after: &[Uuid],
    ) -> StoreResult<Option<RunSpec>> {
        loop {
            let mut tx = self.pool.begin().await?;
            let row: Option<ClaimedRow> = sqlx::query_as(include_str!("../queries/runs/claim.sql"))
                .bind(key.sealing_key().to_bytes())
                .bind(but_of)
                .bind(after)
                .fetch_optional(&mut *tx)
                .await?;
            let Some(row) = row else { return Ok(None) };
            sqlx::query(include_str!("../queries/runs/claimed.sql"))
                .bind(&row.run_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            let run = RunId(row.run_id.clone());
            match open(key, row) {
                Ok(spec) => return Ok(Some(spec)),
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

    /// Records that the engine of `run` runs.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn started(&self, run: &RunId) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/runs/started.sql"))
            .bind(&run.0)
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
            .bind(failure.map(|failure| failure.replace('\0', "\u{FFFD}")))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Those of `runs` that are to go on: the others were cancelled, or given up by another
    /// instance that took this one's place.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn wanted(&self, runs: &[RunId]) -> StoreResult<Vec<RunId>> {
        let ids: Vec<_> = runs.iter().map(|run| run.0.as_str()).collect();
        let wanted: Vec<String> = sqlx::query_scalar(include_str!("../queries/runs/wanted.sql"))
            .bind(ids)
            .fetch_all(&self.pool)
            .await?;
        Ok(wanted.into_iter().map(RunId).collect())
    }

    /// Ends the runs the runner of `key` claimed that are not among `going`, those it follows: the
    /// answer to a claim can be lost with the connection, once the claim is made.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn end_lost(&self, key: &OpeningKey, going: &[RunId]) -> StoreResult<()> {
        let ids: Vec<_> = going.iter().map(|run| run.0.as_str()).collect();
        let lost = sqlx::query(include_str!("../queries/runs/end_lost.sql"))
            .bind(key.sealing_key().to_bytes())
            .bind(ids)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if lost > 0 {
            tracing::warn!(runs = lost, "ended the runs claimed and never followed");
        }
        Ok(())
    }

    /// Listens for the runs asked for or cancelled from now on.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn changed(&self) -> StoreResult<Wakeups> {
        Ok(Wakeups::listen(&self.pool, CHANGED).await?)
    }

    /// Wakes the runners, which look by themselves too, only later.
    async fn notify(&self) {
        let statement = include_str!("../queries/runs/notify.sql");
        if let Err(error) = sqlx::query(statement).execute(&self.pool).await {
            tracing::warn!(%error, "cannot wake the runners");
        }
    }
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

    /// Ends every run asked of a runner of another key, which only the holder of the instance lock
    /// may do: the instance that asked for them is gone, or stops them on finding them ended.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn abandon_others(&self) -> StoreResult<()> {
        let abandoned = sqlx::query(include_str!("../queries/runs/abandon_others.sql"))
            .bind(self.key.to_bytes())
            .execute(&self.runs.pool)
            .await?
            .rows_affected();
        if abandoned > 0 {
            tracing::info!(runs = abandoned, "gave up the runs another fournil left");
        }
        Ok(())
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
        stopping: row.connection_lost.map(|lost| {
            if lost {
                Stopping::ConnectionLost
            } else {
                Stopping::Cancelled
            }
        }),
    })
}

fn unavailable(error: sqlx::Error) -> PortError {
    PortError::Transient(Box::new(StoreError::from(error)))
}

fn other(error: impl std::error::Error + Send + Sync + 'static) -> PortError {
    PortError::Other(Box::new(error))
}
