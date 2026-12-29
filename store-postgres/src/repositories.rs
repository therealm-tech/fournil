//! The repositories each connection reaches, those each workspace attached through one, managed
//! or as context, and the settings of the managed ones. The store keeps what a race could break:
//! one managing workspace per repository, and a connection that reaches what it attaches.

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::num::NonZeroU32;

use domain::connection::ReachableRepository;
use domain::repo::{ForgeId, RepoRef};
use domain::repository::{RepositorySettings, Usage};
use domain::tools::{Tooling, ToolsImage};
use jiff::{SignedDuration, Timestamp};
use sqlx::types::time::OffsetDateTime;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{Page, StoreError, StoreResult, Window, offset, timestamp, violates};
use crate::connections::Due;

/// A stay of a repository in a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stay {
    pub workspace_id: Uuid,
    /// The connection it is reached through; `None` for a past stay whose connection is gone.
    pub connection_id: Option<Uuid>,
    pub repo: RepoRef,
    pub usage: Usage,
    pub settings: RepositorySettings,
    pub attached_at: Timestamp,
    /// `None` while the workspace holds it.
    pub detached_at: Option<Timestamp>,
}

/// A repository attached to a workspace now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holding {
    pub workspace_id: Uuid,
    pub connection_id: Uuid,
    pub repo: RepoRef,
    pub usage: Usage,
    pub settings: RepositorySettings,
    /// When the workspace's current stay of the repository began.
    pub attached_at: Timestamp,
    /// Whether that connection serves, as far as its forge last said.
    pub connected: bool,
}

/// A managed repository's settings beside its workspace's sensitive paths, both read at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guard {
    pub settings: RepositorySettings,
    pub workspace_paths: Vec<String>,
}

/// A repository a connection reaches, as its workspace sees it before attaching it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub path: String,
    /// Whether the credential's owner administers it, which managing it takes.
    pub administered: bool,
    /// What the workspace attached it for already, through any of its connections.
    pub attached_as: Option<Usage>,
    /// Whether another workspace manages it, which leaves this one its context at most.
    pub managed_elsewhere: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AttachError {
    #[error("the workspace has no such connection")]
    UnknownConnection,
    #[error("the connection does not reach `{0}`")]
    Unreachable(String),
    #[error("the connection's account does not administer `{0}`")]
    NotAdministered(String),
    #[error("another workspace manages `{0}`")]
    HeldElsewhere(String),
    #[error("`{0}` is attached to the workspace for another usage")]
    OtherUsage(String),
    #[error("a workspace attaches at most {MAX_ATTACHED} repositories")]
    TooMany,
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The most repositories a workspace attaches at once, whatever for: each is read at every pass, and
/// copied for every run.
pub const MAX_ATTACHED: i64 = 200;
/// How old the list of what a connection reaches may be for an attachment to believe it.
pub(crate) const LIST_HOLDS: SignedDuration = SignedDuration::from_hours(1);

fn usage_str(usage: Usage) -> &'static str {
    match usage {
        Usage::Managed => "managed",
        Usage::Context => "context",
    }
}

fn parse_usage(value: &str) -> Usage {
    match value {
        "managed" => Usage::Managed,
        _ => Usage::Context,
    }
}

fn tooling_columns(tooling: &Tooling) -> (&'static str, Option<&str>) {
    match tooling {
        Tooling::Default => ("default", None),
        Tooling::None => ("none", None),
        Tooling::Image(image) => ("image", Some(image.as_str())),
    }
}

/// An image no longer taken for one gives no tooling, rather than a run in another image.
fn parse_tooling(tooling: &str, image: Option<&str>) -> Tooling {
    match tooling {
        "default" => Tooling::Default,
        _ => image
            .and_then(|image| ToolsImage::parse(image).ok())
            .map_or(Tooling::None, Tooling::Image),
    }
}

#[derive(sqlx::FromRow)]
struct SettingsRow {
    concurrency: i32,
    auto_merge: bool,
    allowed_authors: Option<Vec<String>>,
    sensitive_paths: Vec<String>,
    priority_labels: Vec<String>,
    allowed_paths: Vec<String>,
    tooling: String,
    tools_image: Option<String>,
}

impl From<SettingsRow> for RepositorySettings {
    fn from(row: SettingsRow) -> Self {
        Self {
            concurrency: u32::try_from(row.concurrency)
                .ok()
                .and_then(NonZeroU32::new)
                .unwrap_or(NonZeroU32::MIN),
            auto_merge: row.auto_merge,
            allowed_authors: row.allowed_authors,
            sensitive_paths: row.sensitive_paths,
            priority_labels: row.priority_labels,
            allowed_paths: row.allowed_paths,
            tooling: parse_tooling(&row.tooling, row.tools_image.as_deref()),
        }
    }
}

#[derive(sqlx::FromRow)]
struct GuardRow {
    workspace_id: Uuid,
    forge: String,
    repository_path: String,
    #[sqlx(flatten)]
    settings: SettingsRow,
    workspace_paths: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct StayRow {
    workspace_id: Uuid,
    connection_id: Option<Uuid>,
    forge: String,
    repository_path: String,
    repository_usage: String,
    attached_at: OffsetDateTime,
    detached_at: Option<OffsetDateTime>,
    #[sqlx(flatten)]
    settings: SettingsRow,
}

#[derive(sqlx::FromRow)]
struct HoldingRow {
    connected: bool,
    workspace_id: Uuid,
    connection_id: Uuid,
    forge: String,
    repository_path: String,
    repository_usage: String,
    attached_at: OffsetDateTime,
    #[sqlx(flatten)]
    settings: SettingsRow,
}

#[derive(sqlx::FromRow)]
struct CandidateRow {
    repository_path: String,
    administered: bool,
    attached_as: Option<String>,
    managed_elsewhere: bool,
    total: i64,
}

/// The repositories, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Repositories {
    pool: PgPool,
}

impl Repositories {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The time on the database's clock, which dates the passes over the forges too: what a pass
    /// read is compared with when its repository was attached.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn now(&self) -> StoreResult<Timestamp> {
        let now: OffsetDateTime = sqlx::query_scalar(include_str!("../queries/snapshots/now.sql"))
            .fetch_one(&self.pool)
            .await?;
        Ok(timestamp(now))
    }

    /// Attaches the repositories at `paths` to the workspace from `now`, all of them or none;
    /// one it attached already for the same usage keeps its stay and its settings.
    ///
    /// # Errors
    ///
    /// The first repository that cannot be attached, and why, or the database's.
    pub async fn attach(
        &self,
        workspace: Uuid,
        connection: Uuid,
        usage: Usage,
        paths: &[String],
        now: Timestamp,
    ) -> Result<(), AttachError> {
        let mut tx = self.pool.begin().await.map_err(StoreError)?;
        // Two attachments at once would each count without the other's.
        sqlx::query(include_str!("../queries/repositories/lock_workspace.sql"))
            .bind(workspace)
            .execute(&mut *tx)
            .await
            .map_err(StoreError)?;
        // Held until the end, so that the connection is not deleted under its new repositories.
        let forge = forge_of(&mut tx, workspace, connection)
            .await?
            .ok_or(AttachError::UnknownConnection)?;
        let reached: Vec<(String, bool)> =
            sqlx::query_as(include_str!("../queries/repositories/reached.sql"))
                .bind(connection)
                .bind(paths)
                .bind(offset(now - LIST_HOLDS))
                .fetch_all(&mut *tx)
                .await
                .map_err(StoreError)?;
        // In one order: two attachments that wait for each other would both fail.
        let paths: BTreeSet<_> = paths.iter().collect();
        for path in paths {
            let administered = reached
                .iter()
                .find(|(reached, _)| reached == path)
                .map(|(_, administered)| *administered)
                .ok_or_else(|| AttachError::Unreachable(path.clone()))?;
            if usage == Usage::Managed && !administered {
                return Err(AttachError::NotAdministered(path.clone()));
            }
            let current: Option<String> =
                sqlx::query_scalar(include_str!("../queries/repositories/usage.sql"))
                    .bind(workspace)
                    .bind(&forge.0)
                    .bind(path)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(StoreError)?;
            match current.as_deref().map(parse_usage) {
                Some(current) if current == usage => continue,
                Some(_) => return Err(AttachError::OtherUsage(path.clone())),
                None => {}
            }
            if usage == Usage::Managed {
                // Waits for a detachment under way, whose date the insertion then reads.
                sqlx::query(include_str!("../queries/repositories/lock_managed.sql"))
                    .bind(&forge.0)
                    .bind(path)
                    .execute(&mut *tx)
                    .await
                    .map_err(StoreError)?;
            }
            sqlx::query(include_str!("../queries/repositories/attach.sql"))
                .bind(Uuid::now_v7())
                .bind(workspace)
                .bind(connection)
                .bind(&forge.0)
                .bind(path)
                .bind(usage_str(usage))
                .bind(offset(now))
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    if violates(&e, "workspace_repositories_managed") {
                        AttachError::HeldElsewhere(path.clone())
                    } else if violates(&e, "workspace_repositories_once") {
                        AttachError::OtherUsage(path.clone())
                    } else {
                        StoreError(e).into()
                    }
                })?;
        }
        crate::projects::adopt(&mut tx, workspace).await?;
        let attached: i64 =
            sqlx::query_scalar(include_str!("../queries/repositories/count_attached.sql"))
                .bind(workspace)
                .fetch_one(&mut *tx)
                .await
                .map_err(StoreError)?;
        if attached > MAX_ATTACHED {
            return Err(AttachError::TooMany);
        }
        tx.commit().await.map_err(StoreError)?;
        Ok(())
    }

    /// Ends the workspace's hold on the repository at `now`; its history up to then stays the
    /// workspace's to read. Whether it held it.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn detach(
        &self,
        workspace: Uuid,
        repo: &RepoRef,
        now: Timestamp,
    ) -> StoreResult<bool> {
        let done = sqlx::query(include_str!("../queries/repositories/detach.sql"))
            .bind(workspace)
            .bind(&repo.forge.0)
            .bind(&repo.path)
            .bind(offset(now))
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Replaces the settings of a repository the workspace manages; whether it manages it.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn update_settings(
        &self,
        workspace: Uuid,
        repo: &RepoRef,
        settings: &RepositorySettings,
    ) -> StoreResult<bool> {
        let (tooling, image) = tooling_columns(&settings.tooling);
        let done = sqlx::query(include_str!("../queries/repositories/update_settings.sql"))
            .bind(workspace)
            .bind(&repo.forge.0)
            .bind(&repo.path)
            .bind(i32::try_from(settings.concurrency.get()).unwrap_or(i32::MAX))
            .bind(settings.auto_merge)
            .bind(&settings.allowed_authors)
            .bind(&settings.sensitive_paths)
            .bind(&settings.priority_labels)
            .bind(&settings.allowed_paths)
            .bind(tooling)
            .bind(image)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Every stay of a repository in the workspace, past ones included.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn stays(&self, workspace: Uuid) -> StoreResult<Vec<Stay>> {
        let rows = sqlx::query_as::<_, StayRow>(include_str!("../queries/repositories/stays.sql"))
            .bind(workspace)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| Stay {
                workspace_id: row.workspace_id,
                connection_id: row.connection_id,
                repo: RepoRef::new(&row.forge, &row.repository_path),
                usage: parse_usage(&row.repository_usage),
                settings: row.settings.into(),
                attached_at: timestamp(row.attached_at),
                detached_at: row.detached_at.map(timestamp),
            })
            .collect())
    }

    /// The workspace that managed `repo` at `at`: one at most does at a time.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn manager_at(&self, repo: &RepoRef, at: Timestamp) -> StoreResult<Option<Uuid>> {
        Ok(
            sqlx::query_scalar(include_str!("../queries/repositories/manager_at.sql"))
                .bind(&repo.forge.0)
                .bind(&repo.path)
                .bind(offset(at))
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Every repository attached to a workspace now.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn holdings(&self) -> StoreResult<Vec<Holding>> {
        let rows =
            sqlx::query_as::<_, HoldingRow>(include_str!("../queries/repositories/holdings.sql"))
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .into_iter()
            .map(|row| Holding {
                connected: row.connected,
                workspace_id: row.workspace_id,
                connection_id: row.connection_id,
                repo: RepoRef::new(&row.forge, &row.repository_path),
                usage: parse_usage(&row.repository_usage),
                settings: row.settings.into(),
                attached_at: timestamp(row.attached_at),
            })
            .collect())
    }

    /// What each workspace sets for the repositories it manages now.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn guards(&self) -> StoreResult<HashMap<(Uuid, RepoRef), Guard>> {
        let rows =
            sqlx::query_as::<_, GuardRow>(include_str!("../queries/repositories/guards.sql"))
                .fetch_all(&self.pool)
                .await?;
        let guards = rows.into_iter().map(|row| {
            let repo = RepoRef::new(&row.forge, &row.repository_path);
            let guard = Guard {
                settings: row.settings.into(),
                workspace_paths: row.workspace_paths,
            };
            ((row.workspace_id, repo), guard)
        });
        Ok(guards.collect())
    }

    /// Every repository a workspace manages or reads now, with that workspace.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn attached(&self) -> StoreResult<BTreeSet<(Uuid, RepoRef)>> {
        let rows: Vec<(Uuid, String, String)> =
            sqlx::query_as(include_str!("../queries/repositories/attached.sql"))
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .into_iter()
            .map(|(workspace, forge, path)| (workspace, RepoRef::new(&forge, &path)))
            .collect())
    }

    /// The repositories the workspace's connection reaches whose path holds `needle`, case
    /// ignored, by path; `None` for a connection the workspace does not have.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn candidates(
        &self,
        workspace: Uuid,
        connection: Uuid,
        needle: &str,
        window: Window,
    ) -> StoreResult<Option<Page<Candidate>>> {
        let mut tx = self.pool.begin().await?;
        let Some(forge) = forge_of(&mut tx, workspace, connection).await? else {
            return Ok(None);
        };
        let rows = sqlx::query_as::<_, CandidateRow>(include_str!(
            "../queries/repositories/reachable.sql"
        ))
        .bind(workspace)
        .bind(connection)
        .bind(&forge.0)
        .bind(needle)
        .bind(window.limit)
        .bind(window.offset)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(Page {
            total: rows.first().map_or(0, |row| row.total),
            items: rows
                .into_iter()
                .map(|row| Candidate {
                    path: row.repository_path,
                    administered: row.administered,
                    attached_as: row.attached_as.as_deref().map(parse_usage),
                    managed_elsewhere: row.managed_elsewhere,
                })
                .collect(),
        }))
    }

    /// Replaces what the connection reaches by what the forge listed at `at` with the credential
    /// `due` read, to be listed again at `next`. A path no forge gives is left out: fournil keeps
    /// files under it. Nothing changes once the credential was replaced.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn record_listing(
        &self,
        due: &Due,
        listed: &[ReachableRepository],
        at: Timestamp,
        next: Timestamp,
    ) -> StoreResult<()> {
        let forge = ForgeId::at(&due.url).unwrap_or_else(|| ForgeId(due.url.clone()));
        let (paths, administered): (Vec<&str>, Vec<bool>) = listed
            .iter()
            .filter(|r| RepoRef::new(&forge.0, &r.path).is_well_formed())
            .map(|r| (r.path.as_str(), r.administered))
            .unzip();
        let mut tx = self.pool.begin().await?;
        let current = sqlx::query(include_str!("../queries/connections/record_listed.sql"))
            .bind(due.id)
            .bind(offset(at))
            .bind(offset(next))
            .bind(due.ciphertext())
            .execute(&mut *tx)
            .await?;
        if current.rows_affected() == 0 {
            return Ok(());
        }
        sqlx::query(include_str!("../queries/repositories/clear_listing.sql"))
            .bind(due.id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(include_str!("../queries/repositories/insert_listing.sql"))
            .bind(due.id)
            .bind(paths)
            .bind(administered)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn forge_of(
    tx: &mut Transaction<'static, Postgres>,
    workspace: Uuid,
    connection: Uuid,
) -> StoreResult<Option<ForgeId>> {
    let url: Option<String> =
        sqlx::query_scalar(include_str!("../queries/repositories/lock_connection.sql"))
            .bind(workspace)
            .bind(connection)
            .fetch_optional(&mut **tx)
            .await?;
    Ok(url.and_then(|url| ForgeId::at(&url)))
}
