//! Workspaces, their members and roles, the links that make someone a member, and the
//! repositories each one holds. The store keeps the invariants a race could break: the last
//! owner, the one workspace per repository, and who manages whom, checked under the
//! workspace's lock with the roles as they stand then.

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

use jiff::Timestamp;
use sqlx::types::time::OffsetDateTime;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{Digest, Page, StoreError, StoreResult, Window, offset, timestamp, violates};

/// The four fixed roles of a workspace, from the most to the least power.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkspaceRole {
    Owner,
    Admin,
    Member,
    Viewer,
}

impl WorkspaceRole {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Member => "member",
            Self::Viewer => "viewer",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "owner" => Self::Owner,
            "admin" => Self::Admin,
            "member" => Self::Member,
            _ => Self::Viewer,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Owner => 3,
            Self::Admin => 2,
            Self::Member => 1,
            Self::Viewer => 0,
        }
    }

    /// Whether this role holds at least what `other` holds.
    #[must_use]
    pub fn at_least(self, other: Self) -> bool {
        self.rank() >= other.rank()
    }

    /// Whether this role may give `role` to someone, or change or remove someone who holds
    /// it: owners manage everyone, admins manage members and viewers only.
    #[must_use]
    pub fn manages(self, role: Self) -> bool {
        match self {
            Self::Owner => true,
            Self::Admin => matches!(role, Self::Member | Self::Viewer),
            Self::Member | Self::Viewer => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub id: Uuid,
    /// Its current slug: an earlier one still leads to it.
    pub slug: String,
    pub name: String,
    /// Absent once that account is gone.
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}

/// A workspace someone belongs to, and their role there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Membership {
    pub workspace: Workspace,
    pub role: WorkspaceRole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub user_id: Uuid,
    pub email: String,
    pub role: WorkspaceRole,
    pub joined_at: Timestamp,
    pub has_password: bool,
    /// The login providers of the identities the account linked.
    pub providers: Vec<String>,
}

/// A link that makes the first signed-in account that opens it a member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberInvitation {
    pub id: Uuid,
    /// A note for whoever made the link, never checked against the account that uses it.
    pub email: String,
    pub role: WorkspaceRole,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub used_at: Option<Timestamp>,
    pub used_by: Option<Uuid>,
}

/// What joining with a member invitation makes someone: shown before they join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationPreview {
    pub workspace_name: String,
    pub role: WorkspaceRole,
}

/// A stay of a repository in a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRepository {
    pub forge: String,
    pub path: String,
    pub attached_at: Timestamp,
    /// `None` while the workspace holds it.
    pub detached_at: Option<Timestamp>,
}

/// A repository a workspace holds now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holding {
    pub workspace_id: Uuid,
    pub workspace_slug: String,
    pub workspace_name: String,
    pub forge: String,
    pub path: String,
    /// When the workspace's current stay of the repository began.
    pub attached_at: Timestamp,
}

#[derive(Debug, thiserror::Error)]
pub enum SlugError {
    #[error("another workspace has, or had, this slug")]
    Taken,
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Debug, thiserror::Error)]
pub enum MemberError {
    #[error("the workspace would have no owner left")]
    LastOwner,
    /// The acting account is no member, or does not manage the roles the change touches.
    #[error("this account may not make this change")]
    Forbidden,
    #[error("this account is not a member of the workspace")]
    NotMember,
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Debug, thiserror::Error)]
pub enum JoinError {
    #[error("the link is unknown, used or expired")]
    InvalidLink,
    /// The account's membership as it stands: the link stays unused.
    #[error("this account is a member of the workspace already")]
    AlreadyMember(Membership),
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Debug, thiserror::Error)]
pub enum AttachError {
    #[error("another workspace holds this repository")]
    HeldElsewhere,
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(sqlx::FromRow)]
struct WorkspaceRow {
    id: Uuid,
    slug: String,
    #[sqlx(rename = "display_name")]
    name: String,
    created_by: Option<Uuid>,
    created_at: OffsetDateTime,
}

impl From<WorkspaceRow> for Workspace {
    fn from(row: WorkspaceRow) -> Self {
        Self {
            id: row.id,
            slug: row.slug,
            name: row.name,
            created_by: row.created_by,
            created_at: timestamp(row.created_at),
        }
    }
}

#[derive(sqlx::FromRow)]
struct MembershipRow {
    #[sqlx(flatten)]
    workspace: WorkspaceRow,
    #[sqlx(rename = "member_role")]
    role: String,
}

#[derive(sqlx::FromRow)]
struct MemberRow {
    user_id: Uuid,
    email: String,
    #[sqlx(rename = "member_role")]
    role: String,
    joined_at: OffsetDateTime,
    has_password: bool,
    providers: Vec<String>,
    total: i64,
}

#[derive(sqlx::FromRow)]
struct InvitationRow {
    id: Uuid,
    email: String,
    #[sqlx(rename = "member_role")]
    role: String,
    created_by: Option<Uuid>,
    created_at: OffsetDateTime,
    expires_at: OffsetDateTime,
    used_at: Option<OffsetDateTime>,
    used_by: Option<Uuid>,
}

impl From<InvitationRow> for MemberInvitation {
    fn from(row: InvitationRow) -> Self {
        Self {
            id: row.id,
            email: row.email,
            role: WorkspaceRole::parse(&row.role),
            created_by: row.created_by,
            created_at: timestamp(row.created_at),
            expires_at: timestamp(row.expires_at),
            used_at: row.used_at.map(timestamp),
            used_by: row.used_by,
        }
    }
}

#[derive(sqlx::FromRow)]
struct CountedInvitationRow {
    #[sqlx(flatten)]
    invitation: InvitationRow,
    total: i64,
}

#[derive(sqlx::FromRow)]
struct HeldRow {
    forge: String,
    #[sqlx(rename = "repository_path")]
    path: String,
    attached_at: OffsetDateTime,
    detached_at: Option<OffsetDateTime>,
}

#[derive(sqlx::FromRow)]
struct HoldingRow {
    workspace_id: Uuid,
    workspace_slug: String,
    workspace_name: String,
    forge: String,
    #[sqlx(rename = "repository_path")]
    path: String,
    attached_at: OffsetDateTime,
}

#[derive(sqlx::FromRow)]
struct PreviewRow {
    display_name: String,
    member_role: String,
}

#[derive(sqlx::FromRow)]
struct UsedInvitationRow {
    workspace_id: Uuid,
    #[sqlx(rename = "member_role")]
    role: String,
}

/// The workspaces, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Workspaces {
    pool: PgPool,
}

impl Workspaces {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn begin(&self) -> StoreResult<Transaction<'static, Postgres>> {
        Ok(self.pool.begin().await?)
    }

    /// Creates a workspace with `owner` as its one owner.
    ///
    /// # Errors
    ///
    /// [`SlugError::Taken`] for a slug any workspace has or had, or the database's.
    pub async fn create(
        &self,
        slug: &str,
        name: &str,
        owner: Uuid,
    ) -> Result<Workspace, SlugError> {
        let mut tx = self.begin().await?;
        let id = Uuid::now_v7();
        let row = sqlx::query_as::<_, WorkspaceRow>(include_str!(
            "../queries/workspaces/insert_workspace.sql"
        ))
        .bind(id)
        .bind(slug)
        .bind(name)
        .bind(owner)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            if violates(&e, "workspaces_slug_key") {
                SlugError::Taken
            } else {
                StoreError(e).into()
            }
        })?;
        claim_slug(&mut tx, slug, id).await?;
        sqlx::query(include_str!("../queries/workspaces/insert_member.sql"))
            .bind(id)
            .bind(owner)
            .bind(WorkspaceRole::Owner.as_str())
            .execute(&mut *tx)
            .await
            .map_err(StoreError)?;
        tx.commit().await.map_err(StoreError)?;
        Ok(row.into())
    }

    /// The workspace that has or had `slug`: its current slug tells which.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn by_slug(&self, slug: &str) -> StoreResult<Option<Workspace>> {
        let row = sqlx::query_as::<_, WorkspaceRow>(include_str!(
            "../queries/workspaces/workspace_by_slug.sql"
        ))
        .bind(slug)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(Workspace::from))
    }

    /// # Errors
    ///
    /// The database's.
    pub async fn workspace(&self, id: Uuid) -> StoreResult<Option<Workspace>> {
        let row =
            sqlx::query_as::<_, WorkspaceRow>(include_str!("../queries/workspaces/workspace.sql"))
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(Workspace::from))
    }

    /// The workspaces `user` belongs to, by name.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn workspaces_of(&self, user: Uuid) -> StoreResult<Vec<Membership>> {
        let rows = sqlx::query_as::<_, MembershipRow>(include_str!(
            "../queries/workspaces/workspaces_of.sql"
        ))
        .bind(user)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| Membership {
                workspace: row.workspace.into(),
                role: WorkspaceRole::parse(&row.role),
            })
            .collect())
    }

    /// The role of `user` in the workspace, `None` for someone who is not a member.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn role_of(&self, workspace: Uuid, user: Uuid) -> StoreResult<Option<WorkspaceRole>> {
        let role: Option<String> =
            sqlx::query_scalar(include_str!("../queries/workspaces/role_of.sql"))
                .bind(workspace)
                .bind(user)
                .fetch_optional(&self.pool)
                .await?;
        Ok(role.as_deref().map(WorkspaceRole::parse))
    }

    /// Gives the workspace a new name and slug. Its earlier slugs stay its own, so their URLs
    /// keep leading to it; taking one of them back is allowed.
    ///
    /// # Errors
    ///
    /// [`SlugError::Taken`] for a slug another workspace has or had, or the database's.
    pub async fn rename(
        &self,
        id: Uuid,
        slug: &str,
        name: &str,
    ) -> Result<Option<Workspace>, SlugError> {
        let mut tx = self.begin().await?;
        claim_slug(&mut tx, slug, id).await?;
        let row = sqlx::query_as::<_, WorkspaceRow>(include_str!(
            "../queries/workspaces/update_workspace.sql"
        ))
        .bind(id)
        .bind(slug)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| {
            if violates(&e, "workspaces_slug_key") {
                SlugError::Taken
            } else {
                StoreError(e).into()
            }
        })?;
        tx.commit().await.map_err(StoreError)?;
        Ok(row.map(Workspace::from))
    }

    /// Deletes the workspace with its memberships, invitations, holdings, model providers and
    /// profiles, and records at `now` the purge of every stay of a repository in it, past ones
    /// included: `fournil standalone` erases what the workspace's runs left on disk. Its slugs stay
    /// taken, by no workspace, so that no old link of it ever leads to another one.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn delete(&self, id: Uuid, now: Timestamp) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(include_str!("../queries/workspaces/request_purges.sql"))
            .bind(id)
            .bind(offset(now))
            .execute(&mut *tx)
            .await?;
        sqlx::query(include_str!("../queries/workspaces/delete_workspace.sql"))
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The members, in the order they joined.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn members(&self, workspace: Uuid, window: Window) -> StoreResult<Page<Member>> {
        let rows =
            sqlx::query_as::<_, MemberRow>(include_str!("../queries/workspaces/members.sql"))
                .bind(workspace)
                .bind(window.limit)
                .bind(window.offset)
                .fetch_all(&self.pool)
                .await?;
        let total = rows.first().map_or(0, |r| r.total);
        let items = rows
            .into_iter()
            .map(|row| Member {
                user_id: row.user_id,
                email: row.email,
                role: WorkspaceRole::parse(&row.role),
                joined_at: timestamp(row.joined_at),
                has_password: row.has_password,
                providers: row.providers,
            })
            .collect();
        Ok(Page { items, total })
    }

    /// Gives `user` the role `role` at the request of `actor`, who must manage both the role
    /// `user` holds and `role`, unless that leaves the workspace with no owner.
    ///
    /// # Errors
    ///
    /// [`MemberError::Forbidden`], [`MemberError::LastOwner`], [`MemberError::NotMember`], or
    /// the database's.
    pub async fn set_role(
        &self,
        workspace: Uuid,
        actor: Uuid,
        user: Uuid,
        role: WorkspaceRole,
    ) -> Result<(), MemberError> {
        let mut tx = self.begin().await?;
        lock(&mut tx, workspace).await?;
        let acting = role_in(&mut tx, workspace, actor)
            .await?
            .ok_or(MemberError::Forbidden)?;
        let current = role_in(&mut tx, workspace, user)
            .await?
            .ok_or(MemberError::NotMember)?;
        if !(acting.manages(current) && acting.manages(role)) {
            return Err(MemberError::Forbidden);
        }
        if current == WorkspaceRole::Owner && role != WorkspaceRole::Owner {
            last_owner_stays(&mut tx, workspace).await?;
        }
        sqlx::query(include_str!("../queries/workspaces/set_role.sql"))
            .bind(workspace)
            .bind(user)
            .bind(role.as_str())
            .execute(&mut *tx)
            .await
            .map_err(StoreError)?;
        tx.commit().await.map_err(StoreError)?;
        Ok(())
    }

    /// Takes `user` out of the workspace, with their API tokens for it, at the request of
    /// `actor`, who is `user` leaving or manages the role `user` holds, unless `user` is its
    /// last owner.
    ///
    /// # Errors
    ///
    /// [`MemberError::Forbidden`], [`MemberError::LastOwner`], [`MemberError::NotMember`], or
    /// the database's.
    pub async fn remove_member(
        &self,
        workspace: Uuid,
        actor: Uuid,
        user: Uuid,
    ) -> Result<(), MemberError> {
        let mut tx = self.begin().await?;
        lock(&mut tx, workspace).await?;
        let current = role_in(&mut tx, workspace, user)
            .await?
            .ok_or(MemberError::NotMember)?;
        if actor != user {
            let acting = role_in(&mut tx, workspace, actor)
                .await?
                .ok_or(MemberError::Forbidden)?;
            if !acting.manages(current) {
                return Err(MemberError::Forbidden);
            }
        }
        if current == WorkspaceRole::Owner {
            last_owner_stays(&mut tx, workspace).await?;
        }
        sqlx::query(include_str!("../queries/workspaces/delete_member.sql"))
            .bind(workspace)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(StoreError)?;
        sqlx::query(include_str!(
            "../queries/workspaces/delete_member_tokens.sql"
        ))
        .bind(workspace)
        .bind(user)
        .execute(&mut *tx)
        .await
        .map_err(StoreError)?;
        tx.commit().await.map_err(StoreError)?;
        Ok(())
    }

    /// Creates a link that makes its first user a member with `role`, until `expires_at`, at
    /// the request of `created_by`, who must manage `role`.
    ///
    /// # Errors
    ///
    /// [`MemberError::Forbidden`], or the database's.
    pub async fn create_invitation(
        &self,
        workspace: Uuid,
        digest: &Digest,
        email: &str,
        role: WorkspaceRole,
        created_by: Uuid,
        expires_at: Timestamp,
    ) -> Result<MemberInvitation, MemberError> {
        let mut tx = self.begin().await?;
        lock(&mut tx, workspace).await?;
        let acting = role_in(&mut tx, workspace, created_by).await?;
        if !acting.is_some_and(|a| a.manages(role)) {
            return Err(MemberError::Forbidden);
        }
        let row = sqlx::query_as::<_, InvitationRow>(include_str!(
            "../queries/workspaces/insert_invitation.sql"
        ))
        .bind(Uuid::now_v7())
        .bind(workspace)
        .bind(&digest[..])
        .bind(email)
        .bind(role.as_str())
        .bind(created_by)
        .bind(offset(expires_at))
        .fetch_one(&mut *tx)
        .await
        .map_err(StoreError)?;
        tx.commit().await.map_err(StoreError)?;
        Ok(row.into())
    }

    /// The workspace's invitations that have not expired at `now`, used or not, newest first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn invitations(
        &self,
        workspace: Uuid,
        now: Timestamp,
        window: Window,
    ) -> StoreResult<Page<MemberInvitation>> {
        let rows = sqlx::query_as::<_, CountedInvitationRow>(include_str!(
            "../queries/workspaces/invitations.sql"
        ))
        .bind(workspace)
        .bind(offset(now))
        .bind(window.limit)
        .bind(window.offset)
        .fetch_all(&self.pool)
        .await?;
        let total = rows.first().map_or(0, |r| r.total);
        Ok(Page {
            items: rows.into_iter().map(|r| r.invitation.into()).collect(),
            total,
        })
    }

    /// Withdraws an invitation of the workspace nobody used.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn delete_invitation(&self, workspace: Uuid, id: Uuid) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/workspaces/delete_invitation.sql"))
            .bind(workspace)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The workspace and role of an invitation that [`Workspaces::join`] would accept at `now`,
    /// `None` for any other. It changes nothing.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn preview(
        &self,
        digest: &Digest,
        now: Timestamp,
    ) -> StoreResult<Option<InvitationPreview>> {
        let row = sqlx::query_as::<_, PreviewRow>(include_str!(
            "../queries/workspaces/preview_invitation.sql"
        ))
        .bind(&digest[..])
        .bind(offset(now))
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| InvitationPreview {
            workspace_name: row.display_name,
            role: WorkspaceRole::parse(&row.member_role),
        }))
    }

    /// Makes `user` a member with the invitation's role, and uses the invitation up, in one
    /// transaction: a member already leaves the link usable.
    ///
    /// # Errors
    ///
    /// [`JoinError::InvalidLink`] for a link unknown, used or expired at `now`, or whose
    /// creator no longer manages its role or is disabled; [`JoinError::AlreadyMember`], or
    /// the database's.
    pub async fn join(
        &self,
        digest: &Digest,
        user: Uuid,
        now: Timestamp,
    ) -> Result<Membership, JoinError> {
        let mut tx = self.begin().await?;
        let invitation = sqlx::query_as::<_, UsedInvitationRow>(include_str!(
            "../queries/workspaces/use_invitation.sql"
        ))
        .bind(&digest[..])
        .bind(offset(now))
        .bind(user)
        .fetch_optional(&mut *tx)
        .await
        .map_err(StoreError)?
        .ok_or(JoinError::InvalidLink)?;
        let inserted: Option<Uuid> =
            sqlx::query_scalar(include_str!("../queries/workspaces/insert_member.sql"))
                .bind(invitation.workspace_id)
                .bind(user)
                .bind(&invitation.role)
                .fetch_optional(&mut *tx)
                .await
                .map_err(StoreError)?;
        if inserted.is_none() {
            drop(tx);
            let workspace = self
                .workspace(invitation.workspace_id)
                .await?
                .ok_or(JoinError::InvalidLink)?;
            let role = self
                .role_of(workspace.id, user)
                .await?
                .ok_or(JoinError::InvalidLink)?;
            return Err(JoinError::AlreadyMember(Membership { workspace, role }));
        }
        let workspace =
            sqlx::query_as::<_, WorkspaceRow>(include_str!("../queries/workspaces/workspace.sql"))
                .bind(invitation.workspace_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(StoreError)?;
        tx.commit().await.map_err(StoreError)?;
        Ok(Membership {
            workspace: workspace.into(),
            role: WorkspaceRole::parse(&invitation.role),
        })
    }

    /// Every stay of a repository in the workspace, past ones included.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn repositories(&self, workspace: Uuid) -> StoreResult<Vec<HeldRepository>> {
        let rows =
            sqlx::query_as::<_, HeldRow>(include_str!("../queries/workspaces/repositories.sql"))
                .bind(workspace)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .into_iter()
            .map(|row| HeldRepository {
                forge: row.forge,
                path: row.path,
                attached_at: timestamp(row.attached_at),
                detached_at: row.detached_at.map(timestamp),
            })
            .collect())
    }

    /// The forge and path of each repository some workspace holds.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn held(&self) -> StoreResult<BTreeSet<(String, String)>> {
        let rows: Vec<(String, String)> =
            sqlx::query_as(include_str!("../queries/workspaces/held_paths.sql"))
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().collect())
    }

    /// Every repository some workspace holds now, with that workspace's slug and name.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn holdings(&self) -> StoreResult<Vec<Holding>> {
        let rows = sqlx::query_as::<_, HoldingRow>(include_str!(
            "../queries/workspaces/held_repositories.sql"
        ))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| Holding {
                workspace_id: row.workspace_id,
                workspace_slug: row.workspace_slug,
                workspace_name: row.workspace_name,
                forge: row.forge,
                path: row.path,
                attached_at: timestamp(row.attached_at),
            })
            .collect())
    }

    /// Makes the workspace hold the repository from `now`; holding it already changes nothing.
    ///
    /// # Errors
    ///
    /// [`AttachError::HeldElsewhere`] while another workspace holds it, or the database's.
    pub async fn attach(
        &self,
        workspace: Uuid,
        forge: &str,
        path: &str,
        now: Timestamp,
    ) -> Result<(), AttachError> {
        let holder: Option<Uuid> =
            sqlx::query_scalar(include_str!("../queries/workspaces/holder.sql"))
                .bind(forge)
                .bind(path)
                .fetch_optional(&self.pool)
                .await
                .map_err(StoreError)?;
        match holder {
            Some(id) if id == workspace => return Ok(()),
            Some(_) => return Err(AttachError::HeldElsewhere),
            None => {}
        }
        sqlx::query(include_str!("../queries/workspaces/attach_repository.sql"))
            .bind(Uuid::now_v7())
            .bind(workspace)
            .bind(forge)
            .bind(path)
            .bind(offset(now))
            .execute(&self.pool)
            .await
            .map_err(|e| {
                if violates(&e, "workspace_repositories_held") {
                    AttachError::HeldElsewhere
                } else {
                    StoreError(e).into()
                }
            })?;
        Ok(())
    }

    /// Ends the workspace's hold on the repository at `now`; its history up to then stays the
    /// workspace's to read.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn detach(
        &self,
        workspace: Uuid,
        forge: &str,
        path: &str,
        now: Timestamp,
    ) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/workspaces/detach_repository.sql"))
            .bind(workspace)
            .bind(forge)
            .bind(path)
            .bind(offset(now))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

/// Makes `slug` the workspace's, which it stays: a slug another workspace has or had fails.
async fn claim_slug(
    tx: &mut Transaction<'static, Postgres>,
    slug: &str,
    workspace: Uuid,
) -> Result<(), SlugError> {
    let claimed: Option<String> =
        sqlx::query_scalar(include_str!("../queries/workspaces/claim_slug.sql"))
            .bind(slug)
            .bind(workspace)
            .fetch_optional(&mut **tx)
            .await
            .map_err(StoreError)?;
    claimed.map(|_| ()).ok_or(SlugError::Taken)
}

/// Locks the workspace's row: two changes to its members run one after the other, each
/// reading the roles the other left, so that neither acts on a role that changed meanwhile.
async fn lock(tx: &mut Transaction<'static, Postgres>, workspace: Uuid) -> StoreResult<()> {
    sqlx::query(include_str!("../queries/workspaces/lock_workspace.sql"))
        .bind(workspace)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn role_in(
    tx: &mut Transaction<'static, Postgres>,
    workspace: Uuid,
    user: Uuid,
) -> StoreResult<Option<WorkspaceRole>> {
    let role: Option<String> =
        sqlx::query_scalar(include_str!("../queries/workspaces/role_of.sql"))
            .bind(workspace)
            .bind(user)
            .fetch_optional(&mut **tx)
            .await?;
    Ok(role.as_deref().map(WorkspaceRole::parse))
}

async fn last_owner_stays(
    tx: &mut Transaction<'static, Postgres>,
    workspace: Uuid,
) -> Result<(), MemberError> {
    let owners: i64 = sqlx::query_scalar(include_str!("../queries/workspaces/owners.sql"))
        .bind(workspace)
        .fetch_one(&mut **tx)
        .await
        .map_err(StoreError)?;
    if owners <= 1 {
        Err(MemberError::LastOwner)
    } else {
        Ok(())
    }
}
