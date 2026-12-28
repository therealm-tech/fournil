//! The forge connections of each workspace: what kind each is, the forge it reaches, its
//! credential, sealed to the operator's [`SealingKey`] before it reaches the database, and what the
//! forge said of that credential when last asked.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use domain::connection::{ConnectionKind, CredentialFacts};
use domain::secret::Secret;
use jiff::Timestamp;
use sqlx::types::time::OffsetDateTime;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{Page, StoreError, StoreResult, Window, offset, timestamp, violates};
use crate::credentials::{ConnectionBinding, CredentialError, Keyring, Sealed, SealingKey};
use crate::repositories::LIST_HOLDS;

fn kind_str(kind: ConnectionKind) -> &'static str {
    match kind {
        ConnectionKind::GithubToken => "github_token",
        ConnectionKind::GitlabToken => "gitlab_token",
        ConnectionKind::GithubApp => "github_app",
    }
}

/// GitHub's app ids fit a `bigint` many times over; one that does not is refused by the
/// table's check, as an app without an id is.
fn app_column(app: Option<u64>) -> Option<i64> {
    app.and_then(|id| i64::try_from(id).ok())
}

fn parse_app(column: Option<i64>) -> Option<u64> {
    column.and_then(|id| u64::try_from(id).ok())
}

fn parse_kind(value: &str) -> ConnectionKind {
    match value {
        "github_token" => ConnectionKind::GithubToken,
        "github_app" => ConnectionKind::GithubApp,
        _ => ConnectionKind::GitlabToken,
    }
}

/// A connection as the API shows it: never its credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub id: Uuid,
    pub name: String,
    pub kind: ConnectionKind,
    /// The forge's web address.
    pub url: String,
    /// A GitHub App's id; `None` for a token.
    pub app: Option<u64>,
    pub account: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<Timestamp>,
    pub checked_at: Timestamp,
    /// When the forge last listed the repositories the credential reaches; `None` until it does.
    pub listed_at: Option<Timestamp>,
    /// Why the forge refused the credential when last asked; `None` while it serves.
    pub unusable_reason: Option<String>,
    /// Absent once that account is gone.
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A connection to create, its credential checked at `checked_at`.
#[derive(Debug)]
pub struct NewConnection<'a> {
    pub name: &'a str,
    pub kind: ConnectionKind,
    pub url: &'a str,
    /// A GitHub App's id, whose private key `credential` is; `None` for a token.
    pub app: Option<u64>,
    pub credential: &'a Secret,
    pub facts: &'a CredentialFacts,
    pub checked_at: Timestamp,
    /// Why the forge refused the credential, for one kept all the same: a GitHub App's key,
    /// which GitHub gives once.
    pub unusable_reason: Option<&'a str>,
    pub created_by: Uuid,
}

/// A credential that replaces a connection's, checked at `checked_at`.
#[derive(Debug)]
pub struct Replacement<'a> {
    pub credential: &'a Secret,
    pub facts: &'a CredentialFacts,
    pub checked_at: Timestamp,
}

/// A connection whose credential is read to be used: due for another check or for another list
/// of its repositories, or serving attached ones.
#[derive(Debug, Clone)]
pub struct Due {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub kind: ConnectionKind,
    pub url: String,
    pub app: Option<u64>,
    sealed: Sealed,
}

impl Due {
    /// Its credential, opened with `keyring`.
    ///
    /// # Errors
    ///
    /// [`CredentialError::NoKey`] for one sealed to a key the keyring lacks,
    /// [`CredentialError::Open`] for one sealed for another row or URL.
    pub fn credential(&self, keyring: &Keyring) -> Result<Secret, CredentialError> {
        keyring.open_connection(
            binding(self.workspace_id, self.id, self.kind, &self.url),
            &self.sealed,
        )
    }

    /// The credential as the database holds it, which tells one from the one that replaces it.
    #[must_use]
    pub fn ciphertext(&self) -> &[u8] {
        &self.sealed.ciphertext
    }
}

fn binding(
    workspace: Uuid,
    connection: Uuid,
    kind: ConnectionKind,
    url: &str,
) -> ConnectionBinding<'_> {
    ConnectionBinding {
        workspace,
        connection,
        kind: kind_str(kind),
        url,
    }
}

/// A credential [`ForgeConnections::reseal`] could not seal again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unopened {
    pub workspace: Uuid,
    pub connection: Uuid,
    pub error: CredentialError,
}

/// What [`ForgeConnections::reseal`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Resealed {
    pub resealed: u64,
    pub unopened: Vec<Unopened>,
}

/// A connection close enough to its expiry to warn about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expiring {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub workspace_slug: String,
    pub name: String,
    pub kind: ConnectionKind,
    pub url: String,
    pub account: String,
    pub expires_at: Timestamp,
    /// The last warning given for this credential, in days before its expiry.
    pub warned_days: Option<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectionError {
    #[error("another connection of the workspace has this name")]
    NameTaken,
    #[error(transparent)]
    Credential(#[from] CredentialError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<sqlx::Error> for ConnectionError {
    fn from(error: sqlx::Error) -> Self {
        if violates(&error, "forge_connections_name") {
            Self::NameTaken
        } else {
            Self::Store(StoreError(error))
        }
    }
}

#[derive(sqlx::FromRow)]
struct ConnectionRow {
    id: Uuid,
    display_name: String,
    connection_kind: String,
    web_url: String,
    app_id: Option<i64>,
    account_name: String,
    scopes: Vec<String>,
    expires_at: Option<OffsetDateTime>,
    checked_at: OffsetDateTime,
    listed_at: Option<OffsetDateTime>,
    unusable_reason: Option<String>,
    created_by: Option<Uuid>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
    total: i64,
}

impl From<ConnectionRow> for Connection {
    fn from(row: ConnectionRow) -> Self {
        Self {
            id: row.id,
            name: row.display_name,
            kind: parse_kind(&row.connection_kind),
            url: row.web_url,
            app: parse_app(row.app_id),
            account: row.account_name,
            scopes: row.scopes,
            expires_at: row.expires_at.map(timestamp),
            checked_at: timestamp(row.checked_at),
            listed_at: row.listed_at.map(timestamp),
            unusable_reason: row.unusable_reason,
            created_by: row.created_by,
            created_at: timestamp(row.created_at),
            updated_at: timestamp(row.updated_at),
        }
    }
}

#[derive(sqlx::FromRow)]
struct DueRow {
    id: Uuid,
    workspace_id: Uuid,
    connection_kind: String,
    web_url: String,
    app_id: Option<i64>,
    recipient: Vec<u8>,
    encapsulated_key: Vec<u8>,
    ciphertext: Vec<u8>,
}

impl From<DueRow> for Due {
    fn from(row: DueRow) -> Self {
        Self {
            id: row.id,
            workspace_id: row.workspace_id,
            kind: parse_kind(&row.connection_kind),
            url: row.web_url,
            app: parse_app(row.app_id),
            sealed: Sealed {
                recipient: row.recipient,
                encapsulated_key: row.encapsulated_key,
                ciphertext: row.ciphertext,
            },
        }
    }
}

#[derive(sqlx::FromRow)]
struct ExpiringRow {
    id: Uuid,
    workspace_id: Uuid,
    workspace_slug: String,
    display_name: String,
    connection_kind: String,
    web_url: String,
    account_name: String,
    expires_at: OffsetDateTime,
    warned_days: Option<i32>,
}

/// Repositories of a workspace that go from one of its connections to another, which reaches them
/// too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub workspace_id: Uuid,
    pub workspace_slug: String,
    /// The forge's web address.
    pub url: String,
    pub from: Uuid,
    pub from_name: String,
    pub to: Uuid,
    pub to_name: String,
    pub repositories: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct SubstituteRow {
    repository_id: Uuid,
    repository_path: String,
    workspace_id: Uuid,
    workspace_slug: String,
    forge_url: String,
    from_id: Uuid,
    from_name: String,
    to_id: Uuid,
    to_name: String,
}

/// Which connections are to be checked, by when each was last.
#[derive(Debug, Clone, Copy)]
pub struct CheckBefore<'a> {
    pub any: Timestamp,
    /// One of `refused`, that a forge refused a call since, or one that does not serve and that
    /// repositories wait for.
    pub awaited: Timestamp,
    pub refused: &'a [Uuid],
}

/// The forge connections, on the pool of the database.
#[derive(Debug, Clone)]
pub struct ForgeConnections {
    pool: PgPool,
}

impl ForgeConnections {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Creates a connection in the workspace, its credential sealed to `key` for its row and
    /// its forge.
    ///
    /// # Errors
    ///
    /// [`ConnectionError::NameTaken`], a credential that cannot be sealed, or the database's.
    pub async fn create(
        &self,
        key: &SealingKey,
        workspace: Uuid,
        new: NewConnection<'_>,
    ) -> Result<Connection, ConnectionError> {
        let id = Uuid::now_v7();
        let sealed =
            key.seal_connection(binding(workspace, id, new.kind, new.url), new.credential)?;
        sqlx::query(include_str!("../queries/connections/insert_connection.sql"))
            .bind(id)
            .bind(workspace)
            .bind(new.name)
            .bind(kind_str(new.kind))
            .bind(new.url)
            .bind(&sealed.recipient)
            .bind(&sealed.encapsulated_key)
            .bind(&sealed.ciphertext)
            .bind(&new.facts.account)
            .bind(&new.facts.scopes)
            .bind(new.facts.expires_at.map(offset))
            .bind(offset(new.checked_at))
            .bind(new.created_by)
            .bind(app_column(new.app))
            .bind(new.unusable_reason)
            .execute(&self.pool)
            .await?;
        self.connection(workspace, id)
            .await?
            .ok_or(ConnectionError::Store(StoreError(sqlx::Error::RowNotFound)))
    }

    /// Whether a connection of the workspace has this name.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn named(&self, workspace: Uuid, name: &str) -> StoreResult<bool> {
        Ok(
            sqlx::query_scalar(include_str!("../queries/connections/named.sql"))
                .bind(workspace)
                .bind(name)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// The workspace's connections, by name.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn connections(
        &self,
        workspace: Uuid,
        window: Window,
    ) -> StoreResult<Page<Connection>> {
        let rows = sqlx::query_as::<_, ConnectionRow>(include_str!(
            "../queries/connections/connections.sql"
        ))
        .bind(workspace)
        .bind(window.limit)
        .bind(window.offset)
        .fetch_all(&self.pool)
        .await?;
        let total = rows.first().map_or(0, |r| r.total);
        Ok(Page {
            items: rows.into_iter().map(Connection::from).collect(),
            total,
        })
    }

    /// # Errors
    ///
    /// The database's.
    pub async fn connection(&self, workspace: Uuid, id: Uuid) -> StoreResult<Option<Connection>> {
        let row = sqlx::query_as::<_, ConnectionRow>(include_str!(
            "../queries/connections/connection.sql"
        ))
        .bind(workspace)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(Connection::from))
    }

    /// Renames the connection, and replaces its credential when `replacement` holds one:
    /// sealed to `key` for its row and its forge, with what the forge said of it, and no
    /// warning given yet. `None` for a connection the workspace does not have.
    ///
    /// # Errors
    ///
    /// [`ConnectionError::NameTaken`], a credential that cannot be sealed, or the database's.
    pub async fn update(
        &self,
        key: &SealingKey,
        workspace: Uuid,
        id: Uuid,
        name: Option<&str>,
        replacement: Option<Replacement<'_>>,
    ) -> Result<Option<Connection>, ConnectionError> {
        let mut tx = self.pool.begin().await.map_err(StoreError)?;
        let Some((url, kind)): Option<(String, String)> =
            sqlx::query_as(include_str!("../queries/connections/lock_connection.sql"))
                .bind(workspace)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        if let Some(name) = name {
            sqlx::query(include_str!("../queries/connections/rename_connection.sql"))
                .bind(workspace)
                .bind(id)
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
        if let Some(replacement) = replacement {
            let sealed = key.seal_connection(
                binding(workspace, id, parse_kind(&kind), &url),
                replacement.credential,
            )?;
            sqlx::query(include_str!(
                "../queries/connections/replace_credential.sql"
            ))
            .bind(workspace)
            .bind(id)
            .bind(&sealed.recipient)
            .bind(&sealed.encapsulated_key)
            .bind(&sealed.ciphertext)
            .bind(&replacement.facts.account)
            .bind(&replacement.facts.scopes)
            .bind(replacement.facts.expires_at.map(offset))
            .bind(offset(replacement.checked_at))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await.map_err(StoreError)?;
        Ok(self.connection(workspace, id).await?)
    }

    /// Deletes the connection with its credential, and says what switched. Its repositories go to another connection of the
    /// workspace that reaches them, and the others are detached at `now`. One the workspace does not
    /// have changes nothing.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn delete(
        &self,
        workspace: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> StoreResult<Vec<Switch>> {
        let mut tx = self.pool.begin().await?;
        // Two deletions at once would each count on the other's connection.
        sqlx::query(include_str!("../queries/repositories/lock_workspace.sql"))
            .bind(workspace)
            .execute(&mut *tx)
            .await?;
        sqlx::query(include_str!("../queries/connections/lock_connection.sql"))
            .bind(workspace)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let mut found = substitutes(&mut tx, Some(workspace), now, Leaving::Any).await?;
        found.retain(|row| row.from_id == id);
        let switches = switch(&mut tx, found).await?;
        sqlx::query(include_str!(
            "../queries/repositories/detach_connection.sql"
        ))
        .bind(workspace)
        .bind(id)
        .bind(offset(now))
        .execute(&mut *tx)
        .await?;
        sqlx::query(include_str!("../queries/connections/delete_connection.sql"))
            .bind(workspace)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(switches)
    }

    /// The workspaces with repositories that [`Self::switch_unusable`] would switch at `now`.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn to_switch(&self, now: Timestamp) -> StoreResult<BTreeSet<Uuid>> {
        let mut tx = self.pool.begin().await?;
        let found = substitutes(&mut tx, None, now, Leaving::Unusable).await?;
        Ok(found.iter().map(|row| row.workspace_id).collect())
    }

    /// Switches, at `now`, the repositories of the workspace's connections that no longer serve to
    /// another of its connections that reaches them, and says which.
    ///
    /// # Errors
    ///
    /// The database's: nothing is switched.
    pub async fn switch_unusable(
        &self,
        workspace: Uuid,
        now: Timestamp,
    ) -> StoreResult<Vec<Switch>> {
        let mut tx = self.pool.begin().await?;
        // One deleted or renewed meanwhile would make the choice below wrong.
        sqlx::query(include_str!("../queries/connections/lock_connections.sql"))
            .bind(workspace)
            .execute(&mut *tx)
            .await?;
        let found = substitutes(&mut tx, Some(workspace), now, Leaving::Unusable).await?;
        let switches = switch(&mut tx, found).await?;
        tx.commit().await?;
        Ok(switches)
    }

    /// How many repositories of each connection of the workspace would go to another at `now`, were
    /// it deleted. One none would leave is absent.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn switchable(
        &self,
        workspace: Uuid,
        now: Timestamp,
    ) -> StoreResult<BTreeMap<Uuid, u32>> {
        let mut tx = self.pool.begin().await?;
        let mut switchable = BTreeMap::new();
        for row in substitutes(&mut tx, Some(workspace), now, Leaving::Any).await? {
            *switchable.entry(row.from_id).or_default() += 1;
        }
        Ok(switchable)
    }

    /// Up to `limit` connections of every workspace whose repositories are to be listed at
    /// `now`, the longest waiting first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn list_due(&self, now: Timestamp, limit: i64) -> StoreResult<Vec<Due>> {
        let rows = sqlx::query_as::<_, DueRow>(include_str!("../queries/connections/list_due.sql"))
            .bind(offset(now))
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(Due::from).collect())
    }

    /// Lists the connection's repositories again at `next`, not before. A list the forge `refused`
    /// makes the earlier one worth nothing: the account may have lost what it shows. Nothing changes
    /// once the credential was replaced.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn postpone_listing(
        &self,
        due: &Due,
        next: Timestamp,
        refused: bool,
    ) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/connections/postpone_listing.sql"))
            .bind(due.id)
            .bind(offset(next))
            .bind(due.ciphertext())
            .bind(refused)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The connections some repository is attached through, of every workspace.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn serving(&self) -> StoreResult<Vec<Due>> {
        let rows = sqlx::query_as::<_, DueRow>(include_str!("../queries/connections/serving.sql"))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(Due::from).collect())
    }

    /// Up to `limit` connections of every workspace to check again, the longest waiting first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn due(&self, before: CheckBefore<'_>, limit: i64) -> StoreResult<Vec<Due>> {
        let rows = sqlx::query_as::<_, DueRow>(include_str!("../queries/connections/due.sql"))
            .bind(offset(before.any))
            .bind(offset(before.awaited))
            .bind(before.refused)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(Due::from).collect())
    }

    /// Seals again to the keyring's current public key every credential sealed to a previous
    /// one, so that a rotation ends without a restart. One replaced meanwhile is left as it is.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn reseal(&self, keyring: &Keyring) -> StoreResult<Resealed> {
        let rows = sqlx::query_as::<_, DueRow>(include_str!(
            "../queries/connections/stale_credentials.sql"
        ))
        .bind(keyring.sealing_key().to_bytes())
        .fetch_all(&self.pool)
        .await?;
        let mut done = Resealed::default();
        for due in rows.into_iter().map(Due::from) {
            let sealed = due.credential(keyring).and_then(|credential| {
                keyring.sealing_key().seal_connection(
                    binding(due.workspace_id, due.id, due.kind, &due.url),
                    &credential,
                )
            });
            let sealed = match sealed {
                Ok(sealed) => sealed,
                Err(error) => {
                    done.unopened.push(Unopened {
                        workspace: due.workspace_id,
                        connection: due.id,
                        error,
                    });
                    continue;
                }
            };
            let updated = sqlx::query(include_str!("../queries/connections/reseal_credential.sql"))
                .bind(due.workspace_id)
                .bind(due.id)
                .bind(&sealed.recipient)
                .bind(&sealed.encapsulated_key)
                .bind(&sealed.ciphertext)
                .bind(&due.sealed.ciphertext)
                .execute(&self.pool)
                .await?;
            done.resealed += updated.rows_affected();
        }
        Ok(done)
    }

    /// What the forge said at `at` of the credential `due` read: it serves again, and a new
    /// expiry calls for its warnings again. Nothing changes once the credential was replaced.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn record_facts(
        &self,
        due: &Due,
        facts: &CredentialFacts,
        at: Timestamp,
    ) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/connections/record_facts.sql"))
            .bind(due.id)
            .bind(&facts.account)
            .bind(&facts.scopes)
            .bind(facts.expires_at.map(offset))
            .bind(offset(at))
            .bind(&due.sealed.ciphertext)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The forge refused at `at`, for `reason`, the credential `due` read, unless it was replaced.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn record_refusal(&self, due: &Due, reason: &str, at: Timestamp) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/connections/record_refusal.sql"))
            .bind(due.id)
            .bind(offset(at))
            .bind(reason)
            .bind(&due.sealed.ciphertext)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The credential `due` read was asked about at `at` and nothing was learned: it waits its
    /// turn again.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn record_attempt(&self, due: &Due, at: Timestamp) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/connections/record_attempt.sql"))
            .bind(due.id)
            .bind(offset(at))
            .bind(&due.sealed.ciphertext)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The connections of every workspace expiring by `by` that have not given the warning of
    /// `days` days, or a later one, yet.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn expiring(&self, by: Timestamp, days: u8) -> StoreResult<Vec<Expiring>> {
        let rows =
            sqlx::query_as::<_, ExpiringRow>(include_str!("../queries/connections/expiring.sql"))
                .bind(offset(by))
                .bind(i32::from(days))
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .into_iter()
            .map(|row| Expiring {
                id: row.id,
                workspace_id: row.workspace_id,
                workspace_slug: row.workspace_slug,
                name: row.display_name,
                kind: parse_kind(&row.connection_kind),
                url: row.web_url,
                account: row.account_name,
                expires_at: timestamp(row.expires_at),
                warned_days: row.warned_days.and_then(|d| u8::try_from(d).ok()),
            })
            .collect())
    }

    /// Records the warning of `days` days given for the credential expiring at `expires_at`:
    /// one replaced since keeps its own.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn mark_warned(&self, id: Uuid, expires_at: Timestamp, days: u8) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/connections/mark_warned.sql"))
            .bind(id)
            .bind(offset(expires_at))
            .bind(i32::from(days))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

/// Which connections the repositories would leave.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leaving {
    Any,
    /// Those that no longer serve.
    Unusable,
}

/// What could take over from the connections of `workspace`, or of every one.
async fn substitutes(
    tx: &mut Transaction<'static, Postgres>,
    workspace: Option<Uuid>,
    now: Timestamp,
    leaving: Leaving,
) -> StoreResult<Vec<SubstituteRow>> {
    let rows = sqlx::query_as(include_str!("../queries/repositories/substitutes.sql"))
        .bind(workspace)
        .bind(offset(now))
        .bind(offset(now - LIST_HOLDS))
        .bind(leaving == Leaving::Any)
        .fetch_all(&mut **tx)
        .await?;
    Ok(rows)
}

async fn switch(
    tx: &mut Transaction<'static, Postgres>,
    substitutes: Vec<SubstituteRow>,
) -> StoreResult<Vec<Switch>> {
    if substitutes.is_empty() {
        return Ok(Vec::new());
    }
    let ids = |id: fn(&SubstituteRow) -> Uuid| substitutes.iter().map(id).collect::<Vec<_>>();
    let switched: Vec<Uuid> =
        sqlx::query_scalar(include_str!("../queries/repositories/switch.sql"))
            .bind(ids(|row| row.repository_id))
            .bind(ids(|row| row.from_id))
            .bind(ids(|row| row.to_id))
            .fetch_all(&mut **tx)
            .await?;
    let mut by_pair: BTreeMap<(Uuid, Uuid), Switch> = BTreeMap::new();
    for row in substitutes {
        if !switched.contains(&row.repository_id) {
            continue;
        }
        let switch = by_pair
            .entry((row.from_id, row.to_id))
            .or_insert_with(|| Switch {
                workspace_id: row.workspace_id,
                workspace_slug: row.workspace_slug,
                url: row.forge_url,
                from: row.from_id,
                from_name: row.from_name,
                to: row.to_id,
                to_name: row.to_name,
                repositories: Vec::new(),
            });
        switch.repositories.push(row.repository_path);
    }
    let mut all: Vec<_> = by_pair.into_values().collect();
    for switch in &mut all {
        switch.repositories.sort();
    }
    Ok(all)
}
