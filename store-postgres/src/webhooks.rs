//! The chat webhooks of each workspace: the platform each posts to, its URL, sealed to the
//! operator's [`SealingKey`] before it reaches the database, and why its last message failed.

#[cfg(test)]
mod tests;

use domain::secret::Secret;
use domain::webhook::ChatKind;
use jiff::Timestamp;
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{StoreError, StoreResult, timestamp, violates};
use crate::credentials::{CredentialError, Keyring, Sealed, SealingKey, WebhookBinding};
use crate::resealing::{Resealed, Stale, save};

/// Each event a person must act on is posted once to each.
pub const MAX_WEBHOOKS: usize = 10;

/// A webhook as the API shows it: never its URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Webhook {
    pub id: Uuid,
    pub name: String,
    pub kind: ChatKind,
    /// Why the last message did not go through; `None` when it did.
    pub failure: Option<String>,
    /// Absent once that account is gone.
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug)]
pub struct NewWebhook<'a> {
    pub name: &'a str,
    pub kind: ChatKind,
    pub url: &'a Secret,
    pub created_by: Uuid,
}

/// A webhook to post to.
#[derive(Debug, Clone)]
pub struct Target {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub kind: ChatKind,
    sealed: Sealed,
}

impl Target {
    /// Its URL, opened with `keyring`.
    ///
    /// # Errors
    ///
    /// [`CredentialError::NoKey`] for one sealed to a key the keyring lacks,
    /// [`CredentialError::Open`] for one sealed for another row or kind.
    pub fn url(&self, keyring: &Keyring) -> Result<Secret, CredentialError> {
        keyring.open_webhook(self.binding(), &self.sealed)
    }

    fn binding(&self) -> WebhookBinding<'static> {
        WebhookBinding {
            workspace: self.workspace_id,
            webhook: self.id,
            kind: self.kind.as_str(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WebhookError {
    #[error("another webhook of the workspace has this name")]
    NameTaken,
    #[error("a workspace has at most {MAX_WEBHOOKS} webhooks")]
    TooMany,
    #[error(transparent)]
    Credential(#[from] CredentialError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<sqlx::Error> for WebhookError {
    fn from(error: sqlx::Error) -> Self {
        if violates(&error, "webhooks_name") {
            Self::NameTaken
        } else {
            Self::Store(StoreError(error))
        }
    }
}

/// The table's check allows no other name.
fn kind_of(name: &str) -> StoreResult<ChatKind> {
    ChatKind::parse(name).ok_or_else(|| {
        StoreError(sqlx::Error::Decode(
            format!("`{name}` is no kind of chat").into(),
        ))
    })
}

#[derive(sqlx::FromRow)]
struct WebhookRow {
    id: Uuid,
    display_name: String,
    chat_kind: String,
    failure: Option<String>,
    created_by: Option<Uuid>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

impl TryFrom<WebhookRow> for Webhook {
    type Error = StoreError;

    fn try_from(row: WebhookRow) -> StoreResult<Self> {
        Ok(Self {
            id: row.id,
            name: row.display_name,
            kind: kind_of(&row.chat_kind)?,
            failure: row.failure,
            created_by: row.created_by,
            created_at: timestamp(row.created_at),
            updated_at: timestamp(row.updated_at),
        })
    }
}

#[derive(sqlx::FromRow)]
struct TargetRow {
    id: Uuid,
    workspace_id: Uuid,
    chat_kind: String,
    recipient: Vec<u8>,
    encapsulated_key: Vec<u8>,
    ciphertext: Vec<u8>,
}

impl TryFrom<TargetRow> for Target {
    type Error = StoreError;

    fn try_from(row: TargetRow) -> StoreResult<Self> {
        Ok(Self {
            id: row.id,
            workspace_id: row.workspace_id,
            kind: kind_of(&row.chat_kind)?,
            sealed: Sealed {
                recipient: row.recipient,
                encapsulated_key: row.encapsulated_key,
                ciphertext: row.ciphertext,
            },
        })
    }
}

/// The webhooks, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Webhooks {
    pool: PgPool,
}

impl Webhooks {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Creates a webhook in the workspace, its URL sealed to `key` for its row and its kind.
    ///
    /// # Errors
    ///
    /// [`WebhookError::NameTaken`], [`WebhookError::TooMany`], a URL that cannot be sealed, or the
    /// database's.
    pub async fn create(
        &self,
        key: &SealingKey,
        workspace: Uuid,
        new: NewWebhook<'_>,
    ) -> Result<Webhook, WebhookError> {
        let id = Uuid::now_v7();
        let binding = WebhookBinding {
            workspace,
            webhook: id,
            kind: new.kind.as_str(),
        };
        let sealed = key.seal_webhook(binding, new.url)?;
        let mut tx = self.pool.begin().await?;
        // Two creations at once would each count without the other.
        sqlx::query(include_str!("../queries/repositories/lock_workspace.sql"))
            .bind(workspace)
            .execute(&mut *tx)
            .await?;
        let count: i64 = sqlx::query_scalar(include_str!("../queries/webhooks/count.sql"))
            .bind(workspace)
            .fetch_one(&mut *tx)
            .await?;
        if usize::try_from(count).is_ok_and(|count| count >= MAX_WEBHOOKS) {
            return Err(WebhookError::TooMany);
        }
        sqlx::query(include_str!("../queries/webhooks/insert.sql"))
            .bind(id)
            .bind(workspace)
            .bind(new.name)
            .bind(new.kind.as_str())
            .bind(&sealed.recipient)
            .bind(&sealed.encapsulated_key)
            .bind(&sealed.ciphertext)
            .bind(new.created_by)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.webhook(workspace, id)
            .await?
            .ok_or(WebhookError::Store(StoreError(sqlx::Error::RowNotFound)))
    }

    /// The workspace's webhooks, by name.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn list(&self, workspace: Uuid) -> StoreResult<Vec<Webhook>> {
        sqlx::query_as::<_, WebhookRow>(include_str!("../queries/webhooks/list.sql"))
            .bind(workspace)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(Webhook::try_from)
            .collect()
    }

    /// # Errors
    ///
    /// The database's.
    pub async fn webhook(&self, workspace: Uuid, id: Uuid) -> StoreResult<Option<Webhook>> {
        sqlx::query_as::<_, WebhookRow>(include_str!("../queries/webhooks/webhook.sql"))
            .bind(workspace)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .map(Webhook::try_from)
            .transpose()
    }

    /// Renames the webhook, and replaces its URL when `url` holds one. `None` for a webhook the
    /// workspace does not have.
    ///
    /// # Errors
    ///
    /// [`WebhookError::NameTaken`], a URL that cannot be sealed, or the database's.
    pub async fn update(
        &self,
        key: &SealingKey,
        workspace: Uuid,
        id: Uuid,
        name: Option<&str>,
        url: Option<&Secret>,
    ) -> Result<Option<Webhook>, WebhookError> {
        let mut tx = self.pool.begin().await?;
        let Some(kind) =
            sqlx::query_scalar::<_, String>(include_str!("../queries/webhooks/lock.sql"))
                .bind(workspace)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        if let Some(name) = name {
            sqlx::query(include_str!("../queries/webhooks/rename.sql"))
                .bind(workspace)
                .bind(id)
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
        if let Some(url) = url {
            let binding = WebhookBinding {
                workspace,
                webhook: id,
                kind: &kind,
            };
            let sealed = key.seal_webhook(binding, url)?;
            sqlx::query(include_str!("../queries/webhooks/replace_url.sql"))
                .bind(workspace)
                .bind(id)
                .bind(&sealed.recipient)
                .bind(&sealed.encapsulated_key)
                .bind(&sealed.ciphertext)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(self.webhook(workspace, id).await?)
    }

    /// Deletes the webhook with its URL; one the workspace does not have changes nothing.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn delete(&self, workspace: Uuid, id: Uuid) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/webhooks/delete.sql"))
            .bind(workspace)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Where what concerns the workspace is posted.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn targets(&self, workspace: Uuid) -> StoreResult<Vec<Target>> {
        sqlx::query_as::<_, TargetRow>(include_str!("../queries/webhooks/targets.sql"))
            .bind(workspace)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(Target::try_from)
            .collect()
    }

    /// Records why the last message to `target` failed, or that it went through. Nothing changes
    /// once its URL was replaced.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn record(&self, target: &Target, failure: Option<&str>) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/webhooks/record.sql"))
            .bind(target.id)
            .bind(&target.sealed.ciphertext)
            .bind(failure)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Seals again to the keyring's current public key every URL sealed to a previous one. One
    /// replaced meanwhile is left as it is.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn reseal(&self, keyring: &Keyring) -> StoreResult<Resealed> {
        let stale = sqlx::query_as::<_, TargetRow>(include_str!("../queries/webhooks/stale.sql"))
            .bind(keyring.sealing_key().to_bytes())
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(Target::try_from)
            .collect::<StoreResult<Vec<_>>>()?;
        let sealed = stale.into_iter().map(|target| Stale {
            workspace: target.workspace_id,
            id: target.id,
            sealed: target
                .url(keyring)
                .and_then(|url| keyring.sealing_key().seal_webhook(target.binding(), &url)),
            ciphertext: target.sealed.ciphertext,
        });
        save(
            &self.pool,
            include_str!("../queries/webhooks/reseal_url.sql"),
            sealed,
        )
        .await
    }
}
