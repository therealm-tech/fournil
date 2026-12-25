//! What each run left, in the database: its manifest a row, its bundle and its engine's state
//! `bytea` columns, in parts so that neither side ever holds a whole one in memory.

#[cfg(test)]
mod tests;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use domain::ports::artifacts::ArtifactStore;
use domain::ports::{PortError, PortResult};
use domain::run::{Manifest, RunId};
use domain::ticket::TicketId;
use nix::fcntl::OFlag;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use tracing::{debug, warn};

use crate::accounts::offset;
use crate::storable;

/// The most one row holds, which the tables check.
const PART: usize = 1024 * 1024;
/// How many parts one read of a state takes.
const PARTS_READ: i64 = 16;
/// The largest bundle the store takes.
pub const MAX_BUNDLE: u64 = 512 * 1024 * 1024;
/// The largest state the store takes of one run.
pub const MAX_STATE: u64 = 256 * 1024 * 1024;

/// How long an operation on a few rows may take, the wait for a connection included.
const QUICK: Duration = Duration::from_secs(10);
/// How long storing a whole bundle or a whole state, or erasing a run, may take.
const LONG: Duration = Duration::from_mins(1);
/// How many whole bundles and states move at once: each holds a connection of the pool, which the
/// rest of the component shares.
const LARGE_AT_ONCE: usize = 4;

/// The database's own error is its source and is logged here: what this one says ends up in a
/// run's end, which agents and people read.
#[derive(Debug, thiserror::Error)]
enum ArtifactError {
    #[error("the artifact store's database failed")]
    Database(#[from] sqlx::Error),
    #[error("the artifact store's database took too long")]
    Timeout,
    #[error("{action} {path}: {source}")]
    Io {
        action: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("the {what} is larger than {} MiB", limit / (1024 * 1024))]
    TooLarge { what: &'static str, limit: u64 },
    #[error("the name of an engine's file is not UTF-8: {0:?}")]
    FileName(PathBuf),
    #[error("a run's manifest does not read: {0}")]
    Manifest(#[source] serde_json::Error),
    #[error("not found: {0}")]
    Missing(String),
}

impl From<ArtifactError> for PortError {
    fn from(error: ArtifactError) -> Self {
        match error {
            ArtifactError::Database(_) | ArtifactError::Timeout => Self::Transient(error.into()),
            ArtifactError::Missing(what) => Self::NotFound(what),
            _ => Self::Other(error.into()),
        }
    }
}

fn io_error(action: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> ArtifactError {
    let path = path.to_owned();
    move |source| ArtifactError::Io {
        action,
        path,
        source,
    }
}

/// Runs `work` for `limit` at most, its transaction rolled back past it.
async fn within<T: Send>(
    limit: Duration,
    work: impl Future<Output = Result<T, ArtifactError>> + Send,
) -> PortResult<T> {
    let result = tokio::time::timeout(limit, work)
        .await
        .unwrap_or(Err(ArtifactError::Timeout));
    result.map_err(|error| {
        if let ArtifactError::Database(source) = &error {
            warn!(error = %source, "the artifact store's database failed");
        }
        error.into()
    })
}

/// A byte's place in a file, which no file counts past PostgreSQL's `bigint`.
fn place(at: u64) -> i64 {
    i64::try_from(at).unwrap_or(i64::MAX)
}

fn name(file: &Path) -> Result<&str, ArtifactError> {
    file.to_str()
        .ok_or_else(|| ArtifactError::FileName(file.to_owned()))
}

/// Opens a file an agent may have put something else in place of: a link is refused, and a pipe
/// does not wait for a writer.
async fn open_regular(path: &Path) -> std::io::Result<tokio::fs::File> {
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)
        .await?;
    if file.metadata().await?.is_file() {
        Ok(file)
    } else {
        Err(std::io::Error::other("not a regular file"))
    }
}

/// The next part of `file`, empty at its end.
async fn next_part(file: &mut tokio::fs::File) -> std::io::Result<Vec<u8>> {
    let mut part = Vec::new();
    file.take(PART as u64).read_to_end(&mut part).await?;
    Ok(part)
}

async fn length(file: &tokio::fs::File, path: &Path) -> Result<u64, ArtifactError> {
    let metadata = file.metadata().await.map_err(io_error("reading", path))?;
    Ok(metadata.len())
}

fn manifests(rows: Vec<Value>) -> Result<Vec<Manifest>, ArtifactError> {
    rows.into_iter()
        .map(|row| serde_json::from_value(row).map_err(ArtifactError::Manifest))
        .collect()
}

#[derive(Debug, Clone)]
pub struct PgArtifactStore {
    pool: PgPool,
    large: Arc<Semaphore>,
}

impl PgArtifactStore {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            large: Arc::new(Semaphore::new(LARGE_AT_ONCE)),
        }
    }
}

async fn insert_state(
    conn: &mut PgConnection,
    run: &RunId,
    file: &str,
    at: u64,
    part: &[u8],
) -> Result<(), sqlx::Error> {
    sqlx::query(include_str!("../queries/artifacts/insert_state_part.sql"))
        .bind(&run.0)
        .bind(file)
        .bind(place(at))
        .bind(part)
        .execute(conn)
        .await
        .map(drop)
}

impl ArtifactStore for PgArtifactStore {
    async fn save_manifest(&self, manifest: &Manifest) -> PortResult<()> {
        let document = serde_json::to_value(manifest).map_err(|e| PortError::Other(e.into()))?;
        let ticket = &manifest.ticket;
        let save = sqlx::query(include_str!("../queries/artifacts/save_manifest.sql"))
            .bind(&manifest.run.0)
            .bind(&ticket.repo.forge.0)
            .bind(&ticket.repo.path)
            .bind(place(ticket.issue.0))
            .bind(offset(manifest.started_at))
            .bind(storable(document))
            .execute(&self.pool);
        within(QUICK, async { Ok(save.await?) }).await?;
        debug!(run = %manifest.run, "manifest saved");
        Ok(())
    }

    async fn manifest(&self, run: &RunId) -> PortResult<Option<Manifest>> {
        within(QUICK, async {
            let row: Option<Value> =
                sqlx::query_scalar(include_str!("../queries/artifacts/manifest.sql"))
                    .bind(&run.0)
                    .fetch_optional(&self.pool)
                    .await?;
            Ok(manifests(row.into_iter().collect())?.pop())
        })
        .await
    }

    async fn manifests(&self, ticket: &TicketId) -> PortResult<Vec<Manifest>> {
        let found = within(QUICK, async {
            let rows = sqlx::query_scalar(include_str!("../queries/artifacts/manifests.sql"))
                .bind(&ticket.repo.forge.0)
                .bind(&ticket.repo.path)
                .bind(place(ticket.issue.0))
                .fetch_all(&self.pool)
                .await?;
            manifests(rows)
        })
        .await?;
        debug!(%ticket, runs = found.len(), "manifests of a ticket listed");
        Ok(found)
    }

    async fn manifests_since(&self, since: jiff::Timestamp) -> PortResult<Vec<Manifest>> {
        let found = within(QUICK, async {
            let rows = sqlx::query_scalar(include_str!("../queries/artifacts/manifests_since.sql"))
                .bind(offset(since))
                .fetch_all(&self.pool)
                .await?;
            manifests(rows)
        })
        .await?;
        debug!(%since, runs = found.len(), "recent manifests listed");
        Ok(found)
    }

    async fn save_bundle(&self, run: &RunId, bundle: &Path) -> PortResult<()> {
        let size = within(LONG, async {
            let _turn = self.large.acquire().await;
            let mut file = tokio::fs::File::open(bundle)
                .await
                .map_err(io_error("opening", bundle))?;
            if length(&file, bundle).await? > MAX_BUNDLE {
                return Err(bundle_too_large());
            }
            let mut tx = self.pool.begin().await?;
            sqlx::query(include_str!("../queries/artifacts/delete_bundle.sql"))
                .bind(&run.0)
                .execute(&mut *tx)
                .await?;
            let mut size = 0;
            for number in 0_i32.. {
                let part = next_part(&mut file)
                    .await
                    .map_err(io_error("reading", bundle))?;
                if part.is_empty() {
                    break;
                }
                size += part.len() as u64;
                if size > MAX_BUNDLE {
                    return Err(bundle_too_large());
                }
                sqlx::query(include_str!("../queries/artifacts/insert_bundle_part.sql"))
                    .bind(&run.0)
                    .bind(number)
                    .bind(part)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            Ok(size)
        })
        .await?;
        debug!(%run, size, "bundle saved");
        Ok(())
    }

    async fn fetch_bundle(&self, run: &RunId, into: &Path) -> PortResult<()> {
        within(LONG, async {
            let _turn = self.large.acquire().await;
            let mut file = None;
            for number in 0_i32.. {
                let part: Option<Vec<u8>> =
                    sqlx::query_scalar(include_str!("../queries/artifacts/bundle_part.sql"))
                        .bind(&run.0)
                        .bind(number)
                        .fetch_optional(&self.pool)
                        .await?;
                let Some(part) = part else { break };
                let file = match &mut file {
                    Some(file) => file,
                    None => file.insert(
                        tokio::fs::File::create(into)
                            .await
                            .map_err(io_error("creating", into))?,
                    ),
                };
                file.write_all(&part)
                    .await
                    .map_err(io_error("writing", into))?;
            }
            let mut file =
                file.ok_or_else(|| ArtifactError::Missing(format!("the bundle of run {run}")))?;
            file.flush().await.map_err(io_error("writing", into))
        })
        .await?;
        debug!(%run, into = %into.display(), "bundle fetched");
        Ok(())
    }

    async fn append_state(
        &self,
        run: &RunId,
        file: &Path,
        at: u64,
        bytes: &[u8],
    ) -> PortResult<()> {
        within(QUICK, async {
            let file = name(file)?;
            if at + bytes.len() as u64 > MAX_STATE {
                return Err(state_too_large());
            }
            let mut tx = self.pool.begin().await?;
            // What an earlier try stored, when its answer was lost.
            sqlx::query(include_str!("../queries/artifacts/delete_state_from.sql"))
                .bind(&run.0)
                .bind(file)
                .bind(place(at))
                .execute(&mut *tx)
                .await?;
            let mut at = at;
            for part in bytes.chunks(PART) {
                insert_state(&mut tx, run, file, at, part).await?;
                at += part.len() as u64;
            }
            tx.commit().await?;
            Ok(())
        })
        .await
    }

    async fn save_state(&self, run: &RunId, root: &Path, files: &[PathBuf]) -> PortResult<u64> {
        let size = within(LONG, async {
            let _turn = self.large.acquire().await;
            let mut tx = self.pool.begin().await?;
            // Waits for an append given up while it committed, which would otherwise land after the
            // deletion and leave a part among these.
            sqlx::query(include_str!("../queries/artifacts/lock.sql"))
                .bind(&run.0)
                .execute(&mut *tx)
                .await?;
            sqlx::query(include_str!("../queries/artifacts/delete_state.sql"))
                .bind(&run.0)
                .execute(&mut *tx)
                .await?;
            let mut size = 0;
            for relative in files {
                let path = root.join(relative);
                let relative = name(relative)?;
                let mut file = open_regular(&path)
                    .await
                    .map_err(io_error("opening", &path))?;
                if size + length(&file, &path).await? > MAX_STATE {
                    return Err(state_too_large());
                }
                let mut at = 0;
                loop {
                    let part = next_part(&mut file)
                        .await
                        .map_err(io_error("reading", &path))?;
                    if part.is_empty() {
                        break;
                    }
                    size += part.len() as u64;
                    if size > MAX_STATE {
                        return Err(state_too_large());
                    }
                    insert_state(&mut tx, run, relative, at, &part).await?;
                    at += part.len() as u64;
                }
            }
            tx.commit().await?;
            Ok(size)
        })
        .await?;
        debug!(%run, files = files.len(), size, "engine state saved");
        Ok(size)
    }

    async fn state_files(&self, run: &RunId) -> PortResult<Vec<PathBuf>> {
        within(QUICK, async {
            let files: Vec<String> =
                sqlx::query_scalar(include_str!("../queries/artifacts/state_files.sql"))
                    .bind(&run.0)
                    .fetch_all(&self.pool)
                    .await?;
            Ok(files.into_iter().map(PathBuf::from).collect())
        })
        .await
    }

    async fn read_state(&self, run: &RunId, file: &Path, from: u64) -> PortResult<Vec<u8>> {
        within(QUICK, async {
            let parts: Vec<(i64, Vec<u8>)> =
                sqlx::query_as(include_str!("../queries/artifacts/state_parts.sql"))
                    .bind(&run.0)
                    .bind(name(file)?)
                    .bind(place(from))
                    .bind(PARTS_READ)
                    .fetch_all(&self.pool)
                    .await?;
            let Some((start, _)) = parts.first() else {
                return Ok(Vec::new());
            };
            let before = usize::try_from(place(from) - start).unwrap_or(usize::MAX);
            let parts: Vec<_> = parts.iter().map(|(_, part)| part.as_slice()).collect();
            let mut bytes = parts.concat();
            bytes.drain(..before.min(bytes.len()));
            Ok(bytes)
        })
        .await
    }

    async fn erase(&self, run: &RunId) -> PortResult<()> {
        let erase = sqlx::query(include_str!("../queries/artifacts/erase.sql"))
            .bind(&run.0)
            .execute(&self.pool);
        within(LONG, async { Ok(erase.await?) }).await?;
        debug!(%run, "run erased");
        Ok(())
    }
}

fn bundle_too_large() -> ArtifactError {
    ArtifactError::TooLarge {
        what: "bundle of the run's commits",
        limit: MAX_BUNDLE,
    }
}

fn state_too_large() -> ArtifactError {
    ArtifactError::TooLarge {
        what: "state of the run's engine",
        limit: MAX_STATE,
    }
}
