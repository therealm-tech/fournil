//! A workspace's projects and the repositories in each. The store keeps what a race could break:
//! one default project per workspace, no repository in none, and no repository taken out of a
//! project while a run is in progress on it.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use domain::repo::RepoRef;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{StoreError, StoreResult, violates};

/// The most projects a workspace has.
pub const MAX_PROJECTS: i64 = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub is_default: bool,
    /// Its repositories, and whether each is attached to the workspace now: one the workspace
    /// held stays where it was when it left.
    pub repositories: BTreeMap<RepoRef, bool>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error("another project of the workspace has this name")]
    NameTaken,
    #[error("a workspace has at most {MAX_PROJECTS} projects")]
    TooMany,
    #[error("the default project cannot be deleted")]
    Default,
    #[error("a run is in progress on `{0}`")]
    RunInProgress(String),
    #[error("the workspace has no such project")]
    UnknownProject,
    #[error("the workspace has no such repository")]
    UnknownRepository,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<sqlx::Error> for ProjectError {
    fn from(error: sqlx::Error) -> Self {
        if violates(&error, "projects_name") {
            Self::NameTaken
        } else {
            Self::Store(StoreError(error))
        }
    }
}

#[derive(sqlx::FromRow)]
struct ProjectRow {
    id: Uuid,
    display_name: String,
    is_default: bool,
    forge: Option<String>,
    repository_path: Option<String>,
    attached: Option<bool>,
}

/// The projects, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Projects {
    pool: PgPool,
}

impl Projects {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The workspace's projects, the default one first, then by name.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn list(&self, workspace: Uuid) -> StoreResult<Vec<Project>> {
        let rows = sqlx::query_as::<_, ProjectRow>(include_str!("../queries/projects/list.sql"))
            .bind(workspace)
            .fetch_all(&self.pool)
            .await?;
        let mut projects: Vec<Project> = Vec::new();
        for row in rows {
            if projects.last().is_none_or(|last| last.id != row.id) {
                projects.push(Project {
                    id: row.id,
                    name: row.display_name,
                    is_default: row.is_default,
                    repositories: BTreeMap::new(),
                });
            }
            if let (Some(project), Some(forge), Some(path)) =
                (projects.last_mut(), row.forge, row.repository_path)
            {
                let repo = RepoRef::new(&forge, &path);
                project
                    .repositories
                    .insert(repo, row.attached.unwrap_or_default());
            }
        }
        Ok(projects)
    }

    /// # Errors
    ///
    /// [`ProjectError::NameTaken`], [`ProjectError::TooMany`], or the database's.
    pub async fn create(&self, workspace: Uuid, name: &str) -> Result<Uuid, ProjectError> {
        let mut tx = self.locked(workspace).await?;
        let id = Uuid::now_v7();
        sqlx::query(include_str!("../queries/projects/insert.sql"))
            .bind(id)
            .bind(workspace)
            .bind(name)
            .execute(&mut *tx)
            .await?;
        let count: i64 = sqlx::query_scalar(include_str!("../queries/projects/count.sql"))
            .bind(workspace)
            .fetch_one(&mut *tx)
            .await?;
        if count > MAX_PROJECTS {
            return Err(ProjectError::TooMany);
        }
        tx.commit().await?;
        Ok(id)
    }

    /// # Errors
    ///
    /// [`ProjectError::UnknownProject`], [`ProjectError::NameTaken`], or the database's.
    pub async fn rename(
        &self,
        workspace: Uuid,
        project: Uuid,
        name: &str,
    ) -> Result<(), ProjectError> {
        let done = sqlx::query(include_str!("../queries/projects/rename.sql"))
            .bind(workspace)
            .bind(project)
            .bind(name)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(ProjectError::UnknownProject);
        }
        Ok(())
    }

    /// Makes `project` the one a repository in no other joins.
    ///
    /// # Errors
    ///
    /// [`ProjectError::UnknownProject`], or the database's.
    pub async fn make_default(&self, workspace: Uuid, project: Uuid) -> Result<(), ProjectError> {
        let mut tx = self.locked(workspace).await?;
        sqlx::query(include_str!("../queries/projects/clear_default.sql"))
            .bind(workspace)
            .execute(&mut *tx)
            .await?;
        let done = sqlx::query(include_str!("../queries/projects/set_default.sql"))
            .bind(workspace)
            .bind(project)
            .execute(&mut *tx)
            .await?;
        if done.rows_affected() == 0 {
            return Err(ProjectError::UnknownProject);
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes `project`, whose repositories in no other join the default one; whether there was
    /// one to delete.
    ///
    /// # Errors
    ///
    /// [`ProjectError::Default`], [`ProjectError::RunInProgress`], or the database's.
    pub async fn delete(&self, workspace: Uuid, project: Uuid) -> Result<bool, ProjectError> {
        let mut tx = self.locked(workspace).await?;
        let is_default: Option<bool> =
            sqlx::query_scalar(include_str!("../queries/projects/is_default.sql"))
                .bind(workspace)
                .bind(project)
                .fetch_optional(&mut *tx)
                .await?;
        match is_default {
            None => return Ok(false),
            Some(true) => return Err(ProjectError::Default),
            Some(false) => {}
        }
        let busy: Option<String> = sqlx::query_scalar(include_str!("../queries/projects/busy.sql"))
            .bind(workspace)
            .bind(project)
            .fetch_optional(&mut *tx)
            .await?;
        if let Some(path) = busy {
            return Err(ProjectError::RunInProgress(path));
        }
        sqlx::query(include_str!("../queries/projects/delete.sql"))
            .bind(workspace)
            .bind(project)
            .execute(&mut *tx)
            .await?;
        adopt(&mut tx, workspace).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Puts `repo`, which the workspace has attached, in `projects` and in no other; in the
    /// default one when there is none.
    ///
    /// # Errors
    ///
    /// [`ProjectError::UnknownRepository`], [`ProjectError::UnknownProject`],
    /// [`ProjectError::RunInProgress`] when it would leave a project, or the database's.
    pub async fn assign(
        &self,
        workspace: Uuid,
        repo: &RepoRef,
        projects: &BTreeSet<Uuid>,
    ) -> Result<(), ProjectError> {
        let mut tx = self.locked(workspace).await?;
        let stay: Uuid = sqlx::query_scalar(include_str!("../queries/projects/stay.sql"))
            .bind(workspace)
            .bind(&repo.forge.0)
            .bind(&repo.path)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ProjectError::UnknownRepository)?;
        let wanted: Vec<Uuid> = projects.iter().copied().collect();
        let known: Vec<Uuid> = sqlx::query_scalar(include_str!("../queries/projects/known.sql"))
            .bind(workspace)
            .bind(&wanted)
            .fetch_all(&mut *tx)
            .await?;
        if known.len() != wanted.len() {
            return Err(ProjectError::UnknownProject);
        }
        let wanted = if wanted.is_empty() {
            sqlx::query_scalar(include_str!("../queries/projects/default.sql"))
                .bind(workspace)
                .fetch_all(&mut *tx)
                .await?
        } else {
            wanted
        };
        let current: Vec<Uuid> =
            sqlx::query_scalar(include_str!("../queries/projects/of_stay.sql"))
                .bind(stay)
                .fetch_all(&mut *tx)
                .await?;
        let left: Vec<Uuid> = current
            .into_iter()
            .filter(|project| !wanted.contains(project))
            .collect();
        if !left.is_empty() {
            let running: bool = sqlx::query_scalar(include_str!("../queries/projects/running.sql"))
                .bind(workspace)
                .bind(&repo.forge.0)
                .bind(&repo.path)
                .fetch_one(&mut *tx)
                .await?;
            if running {
                return Err(ProjectError::RunInProgress(repo.path.clone()));
            }
            sqlx::query(include_str!("../queries/projects/leave.sql"))
                .bind(stay)
                .bind(&left)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query(include_str!("../queries/projects/join.sql"))
            .bind(workspace)
            .bind(stay)
            .bind(&wanted)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A transaction that no other change of the workspace's projects or attachments runs beside.
    async fn locked(&self, workspace: Uuid) -> StoreResult<Transaction<'static, Postgres>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(include_str!("../queries/repositories/lock_workspace.sql"))
            .bind(workspace)
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }
}

/// Puts the workspace's repositories that are in no project in the default one.
pub(crate) async fn adopt(
    tx: &mut Transaction<'static, Postgres>,
    workspace: Uuid,
) -> StoreResult<()> {
    sqlx::query(include_str!("../queries/projects/adopt.sql"))
        .bind(workspace)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
