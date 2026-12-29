//! The people who sign in to `fournil ui` and what proves each of them: their password, the
//! identities they linked, their API tokens, and the invitation and reset links an admin made.
//! Every secret arrives here already hashed: the store never sees one in clear.

#[cfg(test)]
mod tests;

use jiff::Timestamp;
use sqlx::types::time::OffsetDateTime;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// Serialises the replicas of the UI that write the super admin as they start.
const SUPER_ADMIN_LOCK: i64 = 0x0066_6f75_7261_646d;

#[derive(Debug, thiserror::Error)]
#[error("the accounts database failed")]
pub struct StoreError(#[from] pub(crate) sqlx::Error);

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceRole {
    /// The account the instance configuration declares: there is at most one.
    SuperAdmin,
    Admin,
}

impl InstanceRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::SuperAdmin => "super_admin",
            Self::Admin => "admin",
        }
    }

    fn parse(value: Option<&str>) -> Option<Self> {
        match value {
            Some("super_admin") => Some(Self::SuperAdmin),
            Some("admin") => Some(Self::Admin),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    /// An Argon2id PHC string; `None` for an account that signs in through providers only.
    pub password_hash: Option<String>,
    pub instance_role: Option<InstanceRole>,
    pub active: bool,
    /// Signed into every session cookie: raising it drops every session of the account.
    pub session_epoch: i64,
    pub created_at: Timestamp,
}

impl std::fmt::Debug for User {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("User")
            .field("id", &self.id)
            .field("instance_role", &self.instance_role)
            .field("active", &self.active)
            .field("session_epoch", &self.session_epoch)
            .finish_non_exhaustive()
    }
}

/// An account on a login provider, linked to one user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub id: Uuid,
    pub user_id: Uuid,
    pub provider: String,
    /// The provider's immutable id for the account.
    pub subject: String,
    /// What the provider last called the account, shown to its person only.
    pub handle: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiToken {
    pub id: Uuid,
    pub user_id: Uuid,
    /// The one workspace it reads.
    pub workspace_id: Uuid,
    /// Whether it creates tickets there too.
    pub creates_tickets: bool,
    pub name: String,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

/// What a token to create is for.
#[derive(Debug, Clone, Copy)]
pub struct NewToken<'a> {
    pub workspace_id: Uuid,
    pub name: &'a str,
    pub creates_tickets: bool,
    pub expires_at: Timestamp,
}

/// Who an API token proves, and what it reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenBearer {
    pub token_id: Uuid,
    pub expires_at: Timestamp,
    pub workspace_id: Uuid,
    pub creates_tickets: bool,
    pub user: User,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub id: Uuid,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordReset {
    pub id: Uuid,
    pub user_id: Uuid,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
}

/// One page of a collection, and how many items the whole collection holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
}

/// Where a page starts, and how many items it holds at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub limit: i64,
    pub offset: i64,
}

/// A link's secret is SHA-256 of its random bytes: the digest is what the store keeps and
/// looks up.
pub type Digest = [u8; 32];

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("an account already has this email")]
    EmailTaken,
    #[error("this identity is linked to an account already")]
    IdentityTaken,
    #[error("the link is unknown, used or expired")]
    InvalidLink,
    #[error("the account was deactivated or signed out everywhere meanwhile")]
    AccountChanged,
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Debug, thiserror::Error)]
pub enum UnlinkError {
    #[error("the account would have no way left to sign in")]
    LastMethod,
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: Uuid,
    email: String,
    password_hash: Option<String>,
    instance_role: Option<String>,
    active: bool,
    session_epoch: i64,
    created_at: OffsetDateTime,
}

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        Self {
            id: row.id,
            email: row.email,
            password_hash: row.password_hash,
            instance_role: InstanceRole::parse(row.instance_role.as_deref()),
            active: row.active,
            session_epoch: row.session_epoch,
            created_at: timestamp(row.created_at),
        }
    }
}

#[derive(sqlx::FromRow)]
struct CountedUserRow {
    #[sqlx(flatten)]
    user: UserRow,
    total: i64,
}

#[derive(sqlx::FromRow)]
struct IdentityRow {
    id: Uuid,
    user_id: Uuid,
    provider: String,
    subject: String,
    handle: String,
    created_at: OffsetDateTime,
}

impl From<IdentityRow> for Identity {
    fn from(row: IdentityRow) -> Self {
        Self {
            id: row.id,
            user_id: row.user_id,
            provider: row.provider,
            subject: row.subject,
            handle: row.handle,
            created_at: timestamp(row.created_at),
        }
    }
}

#[derive(sqlx::FromRow)]
struct TokenRow {
    id: Uuid,
    user_id: Uuid,
    workspace_id: Uuid,
    creates_tickets: bool,
    title: String,
    created_at: OffsetDateTime,
    expires_at: OffsetDateTime,
    last_used_at: Option<OffsetDateTime>,
}

impl From<TokenRow> for ApiToken {
    fn from(row: TokenRow) -> Self {
        Self {
            id: row.id,
            user_id: row.user_id,
            workspace_id: row.workspace_id,
            creates_tickets: row.creates_tickets,
            name: row.title,
            created_at: timestamp(row.created_at),
            expires_at: timestamp(row.expires_at),
            last_used_at: row.last_used_at.map(timestamp),
        }
    }
}

#[derive(sqlx::FromRow)]
struct CountedTokenRow {
    #[sqlx(flatten)]
    token: TokenRow,
    total: i64,
}

#[derive(sqlx::FromRow)]
struct TokenUserRow {
    token_id: Uuid,
    token_expires_at: OffsetDateTime,
    token_workspace_id: Uuid,
    token_creates_tickets: bool,
    #[sqlx(flatten)]
    user: UserRow,
}

#[derive(sqlx::FromRow)]
struct InvitationRow {
    id: Uuid,
    created_by: Option<Uuid>,
    created_at: OffsetDateTime,
    expires_at: OffsetDateTime,
}

impl From<InvitationRow> for Invitation {
    fn from(row: InvitationRow) -> Self {
        Self {
            id: row.id,
            created_by: row.created_by,
            created_at: timestamp(row.created_at),
            expires_at: timestamp(row.expires_at),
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
struct ResetRow {
    id: Uuid,
    user_id: Uuid,
    created_at: OffsetDateTime,
    expires_at: OffsetDateTime,
}

#[derive(sqlx::FromRow)]
struct Locked {
    has_password: bool,
}

/// The super admin the configuration names, and whether an account that was not the super
/// admin had its email: that account's identities, tokens and reset links are then gone.
#[derive(Debug)]
pub struct SuperAdminWritten {
    pub user: User,
    pub took_over: bool,
}

pub(crate) fn timestamp(at: OffsetDateTime) -> Timestamp {
    Timestamp::from_nanosecond(at.unix_timestamp_nanos())
        .expect("PostgreSQL's timestamps are within jiff's range")
}

pub(crate) fn offset(at: Timestamp) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp_nanos(at.as_nanosecond())
        .expect("jiff's timestamps are within time's range")
}

/// Whether `error` breaks the unique index or constraint named `constraint`.
pub(crate) fn violates(error: &sqlx::Error, constraint: &str) -> bool {
    error
        .as_database_error()
        .is_some_and(|e| e.is_unique_violation() && e.constraint() == Some(constraint))
}

pub(crate) fn page<R, T>(rows: Vec<R>, split: impl Fn(R) -> (T, i64)) -> Page<T> {
    let mut total = 0;
    let items = rows
        .into_iter()
        .map(|row| {
            let (item, count) = split(row);
            total = count;
            item
        })
        .collect();
    Page { items, total }
}

/// The accounts, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Accounts {
    pool: PgPool,
}

impl Accounts {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn begin(&self) -> StoreResult<Transaction<'static, Postgres>> {
        Ok(self.pool.begin().await?)
    }

    /// The workspaces these accounts belong to, on the same database.
    #[must_use]
    pub fn workspaces(&self) -> crate::workspaces::Workspaces {
        crate::workspaces::Workspaces::new(self.pool.clone())
    }

    /// The repositories of the workspaces, on the same database.
    #[must_use]
    pub fn repositories(&self) -> crate::repositories::Repositories {
        crate::repositories::Repositories::new(self.pool.clone())
    }

    /// What the UI's replicas count together, on the same database.
    #[must_use]
    pub fn limits(&self) -> crate::limits::Limits {
        crate::limits::Limits::new(self.pool.clone())
    }

    /// The tickets asked of the publishers, on the same database.
    #[must_use]
    pub fn ticket_requests(&self) -> crate::ticket_requests::TicketRequests {
        crate::ticket_requests::TicketRequests::new(self.pool.clone())
    }

    /// The event log, on the same database.
    #[must_use]
    pub fn event_log(&self) -> crate::event_log::PgEventLog {
        crate::event_log::PgEventLog::new(self.pool.clone())
    }

    /// What each run left, on the same database.
    #[must_use]
    pub fn artifacts(&self) -> crate::artifacts::PgArtifactStore {
        crate::artifacts::PgArtifactStore::new(self.pool.clone())
    }

    /// What the forges last said of the tickets, on the same database.
    #[must_use]
    pub fn observations(&self) -> crate::observations::Observations {
        crate::observations::Observations::new(self.pool.clone())
    }

    /// The workspaces' projects, on the same database.
    #[must_use]
    pub fn projects(&self) -> crate::projects::Projects {
        crate::projects::Projects::new(self.pool.clone())
    }

    /// The workspaces' model providers, on the same database.
    #[must_use]
    pub fn providers(&self) -> crate::providers::ModelProviders {
        crate::providers::ModelProviders::new(self.pool.clone())
    }

    /// The workspaces' forge connections, on the same database.
    #[must_use]
    pub fn connections(&self) -> crate::connections::ForgeConnections {
        crate::connections::ForgeConnections::new(self.pool.clone())
    }

    /// The workspaces' chat webhooks, on the same database.
    #[must_use]
    pub fn webhooks(&self) -> crate::webhooks::Webhooks {
        crate::webhooks::Webhooks::new(self.pool.clone())
    }

    /// The workspaces' defaults and profiles, on the same database.
    #[must_use]
    pub fn profiles(&self) -> crate::profiles::Profiles {
        crate::profiles::Profiles::new(self.pool.clone())
    }

    /// The workspaces' budgets, on the same database.
    #[must_use]
    pub fn budgets(&self) -> crate::budgets::Budgets {
        crate::budgets::Budgets::new(self.pool.clone())
    }

    /// The exceptions to the instance's quotas, on the same database.
    #[must_use]
    pub fn quotas(&self) -> crate::quotas::Quotas {
        crate::quotas::Quotas::new(self.pool.clone())
    }

    /// # Errors
    ///
    /// The database's.
    pub async fn user(&self, id: Uuid) -> StoreResult<Option<User>> {
        let row = sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/user.sql"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(User::from))
    }

    /// The account a session proves: `None` when it is gone, deactivated or no longer on
    /// `epoch`, or when the session was logged out of on any replica.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn session_user(
        &self,
        id: Uuid,
        epoch: i64,
        session: &str,
    ) -> StoreResult<Option<User>> {
        let row =
            sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/session_user.sql"))
                .bind(id)
                .bind(epoch)
                .bind(session)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(User::from))
    }

    /// Has `session` prove nothing any more, on every replica; its cookie expires at `until`.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn revoke_session(&self, session: &str, until: Timestamp) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/accounts/revoke_session.sql"))
            .bind(session)
            .bind(offset(until))
            .execute(&self.pool)
            .await?;
        sqlx::query(include_str!(
            "../queries/accounts/delete_expired_revocations.sql"
        ))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The account with `email`, whatever its case.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn user_by_email(&self, email: &str) -> StoreResult<Option<User>> {
        let row =
            sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/user_by_email.sql"))
                .bind(email)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(User::from))
    }

    /// Every account, oldest first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn users(&self, window: Window) -> StoreResult<Page<User>> {
        let rows =
            sqlx::query_as::<_, CountedUserRow>(include_str!("../queries/accounts/users.sql"))
                .bind(window.limit)
                .bind(window.offset)
                .fetch_all(&self.pool)
                .await?;
        Ok(page(rows, |r| (User::from(r.user), r.total)))
    }

    /// Makes the account with `email` the super admin, creating it when none has it, and
    /// takes the role from any other. `password_hash`, when given, replaces its password and
    /// drops its sessions; a new account always gets one.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn make_super_admin(
        &self,
        email: &str,
        password_hash: &str,
        replace_password: bool,
    ) -> StoreResult<SuperAdminWritten> {
        let mut tx = crate::turns::begin(&self.pool).await?;
        // Replicas that start together would each find no account and create it.
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(SUPER_ADMIN_LOCK)
            .execute(&mut *tx)
            .await?;
        let existing =
            sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/user_by_email.sql"))
                .bind(email)
                .fetch_optional(&mut *tx)
                .await?;
        let took_over = existing
            .as_ref()
            .is_some_and(|row| row.instance_role.as_deref() != Some("super_admin"));
        if let Some(row) = existing.as_ref().filter(|_| took_over) {
            // Locked first, so that an identity linked to it meanwhile either commits before
            // the strip, which then deletes it, or waits and finds the epoch changed.
            sqlx::query(include_str!("../queries/accounts/lock_user.sql"))
                .bind(row.id)
                .execute(&mut *tx)
                .await?;
            Self::strip(&mut tx, row.id).await?;
        }
        sqlx::query(include_str!("../queries/accounts/demote_super_admin.sql"))
            .bind(email)
            .execute(&mut *tx)
            .await?;
        let promoted = sqlx::query_as::<_, UserRow>(include_str!(
            "../queries/accounts/promote_super_admin.sql"
        ))
        .bind(email)
        .bind((replace_password || took_over).then_some(password_hash))
        .fetch_optional(&mut *tx)
        .await?;
        let user = match promoted {
            Some(row) => row,
            None => {
                sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/insert_user.sql"))
                    .bind(Uuid::now_v7())
                    .bind(email)
                    .bind(password_hash)
                    .bind(InstanceRole::SuperAdmin.as_str())
                    .fetch_one(&mut *tx)
                    .await?
            }
        };
        tx.commit().await?;
        Ok(SuperAdminWritten {
            user: user.into(),
            took_over,
        })
    }

    /// Takes every credential but the password away from the account: its linked identities,
    /// its API tokens and its pending reset links.
    async fn strip(tx: &mut Transaction<'static, Postgres>, id: Uuid) -> StoreResult<()> {
        for query in [
            include_str!("../queries/accounts/delete_identities_of.sql"),
            include_str!("../queries/accounts/delete_tokens_of.sql"),
            include_str!("../queries/accounts/delete_pending_resets.sql"),
        ] {
            sqlx::query(query).bind(id).execute(&mut **tx).await?;
        }
        Ok(())
    }

    /// Replaces the account's password, drops its sessions and voids its pending reset
    /// links; `None` for an account that is gone or deactivated, or the super admin, whose
    /// password the configuration owns.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn set_password(&self, id: Uuid, password_hash: &str) -> StoreResult<Option<User>> {
        let mut tx = self.begin().await?;
        let row =
            sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/set_password.sql"))
                .bind(id)
                .bind(password_hash)
                .fetch_optional(&mut *tx)
                .await?;
        sqlx::query(include_str!(
            "../queries/accounts/delete_pending_resets.sql"
        ))
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row.map(User::from))
    }

    /// Replaces a hash made with old parameters by one of the same password, its sessions
    /// kept; nothing when the password changed meanwhile.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn rehash_password(&self, id: Uuid, old: &str, new: &str) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/accounts/rehash_password.sql"))
            .bind(id)
            .bind(old)
            .bind(new)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Activates or deactivates the account, a deactivation dropping its sessions; `None` for
    /// an account that is gone, or the super admin, whom the configuration keeps active.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn set_active(&self, id: Uuid, active: bool) -> StoreResult<Option<User>> {
        let row = sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/set_active.sql"))
            .bind(id)
            .bind(active)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(User::from))
    }

    /// Makes the account an instance admin or takes the role away; `None` for an account that
    /// is gone, or the super admin.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn set_admin(&self, id: Uuid, admin: bool) -> StoreResult<Option<User>> {
        let role = admin.then_some(InstanceRole::Admin.as_str());
        let row =
            sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/set_instance_role.sql"))
                .bind(id)
                .bind(role)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(User::from))
    }

    /// Creates an invitation, valid until `expires_at`, that only `digest` redeems.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn create_invitation(
        &self,
        digest: &Digest,
        created_by: Uuid,
        expires_at: Timestamp,
    ) -> StoreResult<Invitation> {
        let row = sqlx::query_as::<_, InvitationRow>(include_str!(
            "../queries/accounts/insert_invitation.sql"
        ))
        .bind(Uuid::now_v7())
        .bind(&digest[..])
        .bind(created_by)
        .bind(offset(expires_at))
        .fetch_one(&self.pool)
        .await?;
        Ok(row.into())
    }

    /// The invitations neither used nor expired at `now`, newest first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn pending_invitations(
        &self,
        now: Timestamp,
        window: Window,
    ) -> StoreResult<Page<Invitation>> {
        let rows = sqlx::query_as::<_, CountedInvitationRow>(include_str!(
            "../queries/accounts/pending_invitations.sql"
        ))
        .bind(offset(now))
        .bind(window.limit)
        .bind(window.offset)
        .fetch_all(&self.pool)
        .await?;
        Ok(page(rows, |r| (Invitation::from(r.invitation), r.total)))
    }

    /// Withdraws an invitation nobody used.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn delete_invitation(&self, id: Uuid) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/accounts/delete_invitation.sql"))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Creates the account an invitation allows, and uses the invitation up, in one
    /// transaction: an email already taken leaves the invitation usable.
    ///
    /// # Errors
    ///
    /// [`CreateError::InvalidLink`] for an invitation unknown, used or expired at `now`, or
    /// whose creator is no longer an active admin, [`CreateError::EmailTaken`], or the
    /// database's.
    pub async fn accept_invitation(
        &self,
        digest: &Digest,
        email: &str,
        password_hash: &str,
        now: Timestamp,
    ) -> Result<User, CreateError> {
        let mut tx = self.begin().await?;
        let invitation: Option<Uuid> =
            sqlx::query_scalar(include_str!("../queries/accounts/use_invitation.sql"))
                .bind(&digest[..])
                .bind(offset(now))
                .fetch_optional(&mut *tx)
                .await
                .map_err(StoreError)?;
        let invitation = invitation.ok_or(CreateError::InvalidLink)?;
        let user =
            sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/insert_user.sql"))
                .bind(Uuid::now_v7())
                .bind(email)
                .bind(password_hash)
                .bind(None::<&str>)
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| {
                    if violates(&e, "users_email") {
                        CreateError::EmailTaken
                    } else {
                        StoreError(e).into()
                    }
                })?;
        sqlx::query(include_str!("../queries/accounts/invitation_used_by.sql"))
            .bind(invitation)
            .bind(user.id)
            .execute(&mut *tx)
            .await
            .map_err(StoreError)?;
        tx.commit().await.map_err(StoreError)?;
        Ok(user.into())
    }

    /// Creates a reset link for the account, valid until `expires_at`, and voids its earlier
    /// ones.
    ///
    /// # Errors
    ///
    /// The database's, a foreign key one for an account that is gone.
    pub async fn create_password_reset(
        &self,
        user_id: Uuid,
        digest: &Digest,
        created_by: Uuid,
        expires_at: Timestamp,
    ) -> StoreResult<PasswordReset> {
        let mut tx = self.begin().await?;
        sqlx::query(include_str!("../queries/accounts/lock_user.sql"))
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(include_str!(
            "../queries/accounts/delete_pending_resets.sql"
        ))
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        let row =
            sqlx::query_as::<_, ResetRow>(include_str!("../queries/accounts/insert_reset.sql"))
                .bind(Uuid::now_v7())
                .bind(&digest[..])
                .bind(user_id)
                .bind(created_by)
                .bind(offset(expires_at))
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(PasswordReset {
            id: row.id,
            user_id: row.user_id,
            created_at: timestamp(row.created_at),
            expires_at: timestamp(row.expires_at),
        })
    }

    /// Sets the password a reset link allows and uses the link up. A reset recovers an
    /// account someone else may hold: its sessions drop, and its API tokens and linked
    /// identities go.
    ///
    /// # Errors
    ///
    /// [`CreateError::InvalidLink`] for a link unknown, used or expired at `now`, whose
    /// account is deactivated or the super admin, or whose creator is no longer an active
    /// admin, or the database's.
    pub async fn redeem_password_reset(
        &self,
        digest: &Digest,
        password_hash: &str,
        now: Timestamp,
    ) -> Result<User, CreateError> {
        let mut tx = self.begin().await?;
        let user_id: Option<Uuid> =
            sqlx::query_scalar(include_str!("../queries/accounts/use_reset.sql"))
                .bind(&digest[..])
                .bind(offset(now))
                .fetch_optional(&mut *tx)
                .await
                .map_err(StoreError)?;
        let user_id = user_id.ok_or(CreateError::InvalidLink)?;
        let user =
            sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/set_password.sql"))
                .bind(user_id)
                .bind(password_hash)
                .fetch_optional(&mut *tx)
                .await
                .map_err(StoreError)?
                .ok_or(CreateError::InvalidLink)?;
        Self::strip(&mut tx, user_id).await?;
        tx.commit().await.map_err(StoreError)?;
        Ok(user.into())
    }

    /// Whether `digest` is a reset link [`Self::redeem_password_reset`] would take at `now`:
    /// checked before the costly hash of the new password.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn reset_pending(&self, digest: &Digest, now: Timestamp) -> StoreResult<bool> {
        Ok(
            sqlx::query_scalar(include_str!("../queries/accounts/reset_pending.sql"))
                .bind(&digest[..])
                .bind(offset(now))
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Whether `digest` is an invitation [`Self::accept_invitation`] would take at `now`:
    /// checked before the costly hash of the password.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn invitation_pending(&self, digest: &Digest, now: Timestamp) -> StoreResult<bool> {
        Ok(
            sqlx::query_scalar(include_str!("../queries/accounts/invitation_pending.sql"))
                .bind(&digest[..])
                .bind(offset(now))
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// The identity `subject` on `provider`, whoever it is linked to.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn identity(&self, provider: &str, subject: &str) -> StoreResult<Option<Identity>> {
        let row =
            sqlx::query_as::<_, IdentityRow>(include_str!("../queries/accounts/identity.sql"))
                .bind(provider)
                .bind(subject)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(Identity::from))
    }

    /// The identities linked to the account, oldest first: a handful at most, one per login
    /// provider.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn identities_of(&self, user_id: Uuid) -> StoreResult<Vec<Identity>> {
        let rows =
            sqlx::query_as::<_, IdentityRow>(include_str!("../queries/accounts/identities_of.sql"))
                .bind(user_id)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(Identity::from).collect())
    }

    /// Records the provider's current name for the account.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn rename_identity(&self, id: Uuid, handle: &str) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/accounts/rename_identity.sql"))
            .bind(id)
            .bind(handle)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Links an identity to the account, while it is active and still on `session_epoch`,
    /// that of the session asking.
    ///
    /// # Errors
    ///
    /// [`CreateError::IdentityTaken`] when it is linked already, to this account or another,
    /// [`CreateError::AccountChanged`] when the account was deactivated or its sessions
    /// dropped, or the database's.
    pub async fn link_identity(
        &self,
        user_id: Uuid,
        session_epoch: i64,
        provider: &str,
        subject: &str,
        handle: &str,
    ) -> Result<Identity, CreateError> {
        let row = sqlx::query_as::<_, IdentityRow>(include_str!(
            "../queries/accounts/insert_identity.sql"
        ))
        .bind(Uuid::now_v7())
        .bind(user_id)
        .bind(provider)
        .bind(subject)
        .bind(handle)
        .bind(session_epoch)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            if violates(&e, "identities_provider_subject_key") {
                CreateError::IdentityTaken
            } else {
                StoreError(e).into()
            }
        })?;
        row.map(Identity::from).ok_or(CreateError::AccountChanged)
    }

    /// Creates an account with no password, which signs in through the identity it is
    /// created with.
    ///
    /// # Errors
    ///
    /// [`CreateError::EmailTaken`], [`CreateError::IdentityTaken`], or the database's.
    pub async fn create_user_with_identity(
        &self,
        email: &str,
        provider: &str,
        subject: &str,
        handle: &str,
    ) -> Result<User, CreateError> {
        let mut tx = self.begin().await?;
        let user =
            sqlx::query_as::<_, UserRow>(include_str!("../queries/accounts/insert_user.sql"))
                .bind(Uuid::now_v7())
                .bind(email)
                .bind(None::<&str>)
                .bind(None::<&str>)
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| {
                    if violates(&e, "users_email") {
                        CreateError::EmailTaken
                    } else {
                        StoreError(e).into()
                    }
                })?;
        sqlx::query(include_str!("../queries/accounts/insert_identity.sql"))
            .bind(Uuid::now_v7())
            .bind(user.id)
            .bind(provider)
            .bind(subject)
            .bind(handle)
            .bind(user.session_epoch)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                if violates(&e, "identities_provider_subject_key") {
                    CreateError::IdentityTaken
                } else {
                    StoreError(e).into()
                }
            })?;
        tx.commit().await.map_err(StoreError)?;
        Ok(user.into())
    }

    /// Unlinks one of the account's identities, unless it is the last way the account signs
    /// in. An identity of another account, or one already gone, changes nothing.
    ///
    /// # Errors
    ///
    /// [`UnlinkError::LastMethod`], or the database's.
    pub async fn unlink_identity(&self, user_id: Uuid, id: Uuid) -> Result<(), UnlinkError> {
        let mut tx = self.begin().await?;
        let locked = sqlx::query_as::<_, Locked>(include_str!("../queries/accounts/lock_user.sql"))
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(StoreError)?;
        let Some(locked) = locked else {
            return Ok(());
        };
        let deleted = sqlx::query(include_str!("../queries/accounts/delete_identity.sql"))
            .bind(id)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(StoreError)?
            .rows_affected();
        // Counted by a statement of its own: it then sees an unlink that committed while
        // this one waited for the lock, which the locking statement's snapshot predates.
        if deleted > 0 && !locked.has_password {
            let left: i64 =
                sqlx::query_scalar(include_str!("../queries/accounts/count_identities.sql"))
                    .bind(user_id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(StoreError)?;
            if left == 0 {
                return Err(UnlinkError::LastMethod);
            }
        }
        tx.commit().await.map_err(StoreError)?;
        Ok(())
    }

    /// Stores the token `new` of the account under `digest`, and forgets its tokens expired at
    /// `now`; `None` when the account is no member of the token's workspace.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn create_token(
        &self,
        user_id: Uuid,
        new: &NewToken<'_>,
        digest: &Digest,
        now: Timestamp,
    ) -> StoreResult<Option<ApiToken>> {
        let mut tx = self.begin().await?;
        sqlx::query(include_str!(
            "../queries/accounts/delete_expired_tokens.sql"
        ))
        .bind(user_id)
        .bind(offset(now))
        .execute(&mut *tx)
        .await?;
        let row =
            sqlx::query_as::<_, TokenRow>(include_str!("../queries/accounts/insert_token.sql"))
                .bind(Uuid::now_v7())
                .bind(user_id)
                .bind(new.name)
                .bind(&digest[..])
                .bind(offset(new.expires_at))
                .bind(new.workspace_id)
                .bind(new.creates_tickets)
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(row.map(ApiToken::from))
    }

    /// The account's tokens unexpired at `now`, newest first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn tokens_of(
        &self,
        user_id: Uuid,
        now: Timestamp,
        window: Window,
    ) -> StoreResult<Page<ApiToken>> {
        let rows =
            sqlx::query_as::<_, CountedTokenRow>(include_str!("../queries/accounts/tokens_of.sql"))
                .bind(user_id)
                .bind(offset(now))
                .bind(window.limit)
                .bind(window.offset)
                .fetch_all(&self.pool)
                .await?;
        Ok(page(rows, |r| (ApiToken::from(r.token), r.total)))
    }

    /// Revokes one of the account's tokens. Another account's, or one already gone, changes
    /// nothing.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn delete_token(&self, user_id: Uuid, id: Uuid) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/accounts/delete_token.sql"))
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The token stored under `digest`, unexpired at `now` and of an active account, with its
    /// account, workspace and expiry; records its use, at most once a minute.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn authenticate_token(
        &self,
        digest: &Digest,
        now: Timestamp,
    ) -> StoreResult<Option<TokenBearer>> {
        let row = sqlx::query_as::<_, TokenUserRow>(include_str!(
            "../queries/accounts/token_by_digest.sql"
        ))
        .bind(&digest[..])
        .bind(offset(now))
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        sqlx::query(include_str!("../queries/accounts/touch_token.sql"))
            .bind(row.token_id)
            .bind(offset(now))
            .execute(&self.pool)
            .await?;
        Ok(Some(TokenBearer {
            token_id: row.token_id,
            expires_at: timestamp(row.token_expires_at),
            workspace_id: row.token_workspace_id,
            creates_tickets: row.token_creates_tickets,
            user: row.user.into(),
        }))
    }
}
