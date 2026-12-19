//! The model providers of each workspace: what kind each is, where it points, the models an
//! OpenAI-compatible one declares, and its credential, sealed with a [`CredentialKey`] before
//! it reaches the database.

#[cfg(test)]
pub(crate) mod tests;

use std::collections::HashMap;

use domain::secret::Secret;
use jiff::Timestamp;
use sqlx::types::time::OffsetDateTime;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{Page, StoreError, StoreResult, Window, timestamp, violates};
use crate::credentials::{CredentialError, CredentialKey, Sealed};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKind {
    /// An Anthropic API key.
    AnthropicApiKey,
    /// A Claude subscription's OAuth token, as `claude setup-token` makes.
    ClaudeSubscription,
    /// An endpoint speaking the API of `OpenAI`, with an optional key.
    OpenaiCompatible,
}

impl ProviderKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AnthropicApiKey => "anthropic_api_key",
            Self::ClaudeSubscription => "claude_subscription",
            Self::OpenaiCompatible => "openai_compatible",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "anthropic_api_key" => Self::AnthropicApiKey,
            "claude_subscription" => Self::ClaudeSubscription,
            _ => Self::OpenaiCompatible,
        }
    }
}

/// A model an OpenAI-compatible provider declares, with its prices in US dollars per million
/// tokens when known.
#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredModel {
    pub model: String,
    pub input_usd_per_mtok: Option<f64>,
    pub output_usd_per_mtok: Option<f64>,
}

/// A provider as the API shows it: never its credential, only whether it has one.
#[derive(Debug, Clone, PartialEq)]
pub struct Provider {
    pub id: Uuid,
    pub name: String,
    pub kind: ProviderKind,
    /// An OpenAI-compatible provider's only.
    pub base_url: Option<String>,
    pub has_credential: bool,
    /// An OpenAI-compatible provider's only, by name.
    pub models: Vec<DeclaredModel>,
    /// Absent once that account is gone.
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A provider to create.
#[derive(Debug)]
pub struct NewProvider<'a> {
    pub name: &'a str,
    pub kind: ProviderKind,
    pub base_url: Option<&'a str>,
    pub credential: Option<&'a Secret>,
    pub models: &'a [DeclaredModel],
    pub created_by: Uuid,
}

/// What a change to a provider replaces; `None` keeps what it has.
#[derive(Debug, Default)]
pub struct ProviderChange<'a> {
    pub name: Option<&'a str>,
    pub base_url: Option<&'a str>,
    pub credential: Option<&'a Secret>,
    pub models: Option<&'a [DeclaredModel]>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("another provider of the workspace has this name")]
    NameTaken,
    #[error("the defaults or a profile use this provider")]
    InUse,
    #[error(transparent)]
    Credential(#[from] CredentialError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<sqlx::Error> for ProviderError {
    fn from(error: sqlx::Error) -> Self {
        if violates(&error, "model_providers_name") {
            Self::NameTaken
        } else if references(&error, "profile_models_provider") {
            Self::InUse
        } else {
            Self::Store(StoreError(error))
        }
    }
}

/// Whether `error` breaks the foreign key named `constraint`.
pub(crate) fn references(error: &sqlx::Error, constraint: &str) -> bool {
    error
        .as_database_error()
        .is_some_and(|e| e.is_foreign_key_violation() && e.constraint() == Some(constraint))
}

#[derive(sqlx::FromRow)]
struct ProviderRow {
    id: Uuid,
    #[sqlx(rename = "display_name")]
    name: String,
    #[sqlx(rename = "provider_kind")]
    kind: String,
    base_url: Option<String>,
    has_credential: bool,
    created_by: Option<Uuid>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
    total: i64,
}

#[derive(sqlx::FromRow)]
struct ModelRow {
    provider_id: Uuid,
    #[sqlx(rename = "model_id")]
    model: String,
    input_usd_per_mtok: Option<f64>,
    output_usd_per_mtok: Option<f64>,
}

#[derive(sqlx::FromRow)]
struct SealedRow {
    base_url: Option<String>,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
}

/// The model providers, on the pool of the database.
#[derive(Debug, Clone)]
pub struct ModelProviders {
    pool: PgPool,
}

impl ModelProviders {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Creates a provider in the workspace, its credential sealed under `key` for its row and
    /// its base URL.
    ///
    /// # Errors
    ///
    /// [`ProviderError::NameTaken`], a credential that cannot be sealed, or the database's.
    pub async fn create(
        &self,
        key: &CredentialKey,
        workspace: Uuid,
        new: NewProvider<'_>,
    ) -> Result<Provider, ProviderError> {
        let id = Uuid::now_v7();
        let sealed = new
            .credential
            .map(|credential| key.seal(workspace, id, new.base_url, credential))
            .transpose()?;
        let mut tx = self.pool.begin().await.map_err(StoreError)?;
        sqlx::query(include_str!("../queries/providers/insert_provider.sql"))
            .bind(id)
            .bind(workspace)
            .bind(new.name)
            .bind(new.kind.as_str())
            .bind(new.base_url)
            .bind(sealed.as_ref().map(|s| s.nonce.as_slice()))
            .bind(sealed.as_ref().map(|s| s.ciphertext.as_slice()))
            .bind(new.created_by)
            .execute(&mut *tx)
            .await?;
        insert_models(&mut tx, id, new.models).await?;
        tx.commit().await.map_err(StoreError)?;
        self.provider(workspace, id)
            .await?
            .ok_or(ProviderError::Store(StoreError(sqlx::Error::RowNotFound)))
    }

    /// The workspace's providers, by name.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn providers(&self, workspace: Uuid, window: Window) -> StoreResult<Page<Provider>> {
        let rows =
            sqlx::query_as::<_, ProviderRow>(include_str!("../queries/providers/providers.sql"))
                .bind(workspace)
                .bind(window.limit)
                .bind(window.offset)
                .fetch_all(&self.pool)
                .await?;
        let total = rows.first().map_or(0, |r| r.total);
        Ok(Page {
            items: self.with_models(rows).await?,
            total,
        })
    }

    /// # Errors
    ///
    /// The database's.
    pub async fn provider(&self, workspace: Uuid, id: Uuid) -> StoreResult<Option<Provider>> {
        let row =
            sqlx::query_as::<_, ProviderRow>(include_str!("../queries/providers/provider.sql"))
                .bind(workspace)
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(self.with_models(row.into_iter().collect()).await?.pop())
    }

    /// Changes what `change` sets of the provider, a new credential sealed under `key` for
    /// the base URL the provider has after the change. `None` for a provider the workspace
    /// does not have. A new base URL with no new credential leaves the stored one sealed for
    /// the former, which then no longer opens.
    ///
    /// # Errors
    ///
    /// [`ProviderError::NameTaken`], a credential that cannot be sealed, or the database's.
    pub async fn update(
        &self,
        key: &CredentialKey,
        workspace: Uuid,
        id: Uuid,
        change: ProviderChange<'_>,
    ) -> Result<Option<Provider>, ProviderError> {
        let mut tx = self.pool.begin().await.map_err(StoreError)?;
        let Some(stored_base_url): Option<Option<String>> =
            sqlx::query_scalar(include_str!("../queries/providers/lock_provider.sql"))
                .bind(workspace)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        let base_url = change.base_url.or(stored_base_url.as_deref());
        let sealed = change
            .credential
            .map(|credential| key.seal(workspace, id, base_url, credential))
            .transpose()?;
        let updated: Option<Uuid> =
            sqlx::query_scalar(include_str!("../queries/providers/update_provider.sql"))
                .bind(workspace)
                .bind(id)
                .bind(change.name)
                .bind(change.base_url)
                .bind(sealed.as_ref().map(|s| s.nonce.as_slice()))
                .bind(sealed.as_ref().map(|s| s.ciphertext.as_slice()))
                .fetch_optional(&mut *tx)
                .await?;
        if updated.is_none() {
            return Ok(None);
        }
        if let Some(models) = change.models {
            sqlx::query(include_str!("../queries/providers/delete_models.sql"))
                .bind(id)
                .execute(&mut *tx)
                .await?;
            insert_models(&mut tx, id, models).await?;
        }
        tx.commit().await.map_err(StoreError)?;
        Ok(self.provider(workspace, id).await?)
    }

    /// The provider's credential, opened with `key`; `None` for a provider the workspace does
    /// not have, or that has none.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Open`] for one sealed under another key or for another row, or the
    /// database's.
    pub async fn credential(
        &self,
        key: &CredentialKey,
        workspace: Uuid,
        id: Uuid,
    ) -> Result<Option<Secret>, ProviderError> {
        let row = sqlx::query_as::<_, SealedRow>(include_str!(
            "../queries/providers/sealed_credential.sql"
        ))
        .bind(workspace)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError)?;
        row.map(|row| {
            key.open(
                workspace,
                id,
                row.base_url.as_deref(),
                &Sealed {
                    nonce: row.nonce,
                    ciphertext: row.ciphertext,
                },
            )
        })
        .transpose()
        .map_err(ProviderError::from)
    }

    /// Deletes the provider with its credential and declared models; one the workspace does
    /// not have changes nothing.
    ///
    /// # Errors
    ///
    /// [`ProviderError::InUse`] while the defaults or a profile use it, or the database's.
    pub async fn delete(&self, workspace: Uuid, id: Uuid) -> Result<(), ProviderError> {
        sqlx::query(include_str!("../queries/providers/delete_provider.sql"))
            .bind(workspace)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn with_models(&self, rows: Vec<ProviderRow>) -> StoreResult<Vec<Provider>> {
        let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
        let mut declared: HashMap<Uuid, Vec<DeclaredModel>> = HashMap::new();
        let models = sqlx::query_as::<_, ModelRow>(include_str!("../queries/providers/models.sql"))
            .bind(&ids)
            .fetch_all(&self.pool)
            .await?;
        for row in models {
            declared
                .entry(row.provider_id)
                .or_default()
                .push(DeclaredModel {
                    model: row.model,
                    input_usd_per_mtok: row.input_usd_per_mtok,
                    output_usd_per_mtok: row.output_usd_per_mtok,
                });
        }
        Ok(rows
            .into_iter()
            .map(|row| Provider {
                models: declared.remove(&row.id).unwrap_or_default(),
                id: row.id,
                name: row.name,
                kind: ProviderKind::parse(&row.kind),
                base_url: row.base_url,
                has_credential: row.has_credential,
                created_by: row.created_by,
                created_at: timestamp(row.created_at),
                updated_at: timestamp(row.updated_at),
            })
            .collect())
    }
}

async fn insert_models(
    tx: &mut Transaction<'static, Postgres>,
    provider: Uuid,
    models: &[DeclaredModel],
) -> Result<(), sqlx::Error> {
    if models.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = models.iter().map(|m| m.model.as_str()).collect();
    let inputs: Vec<Option<f64>> = models.iter().map(|m| m.input_usd_per_mtok).collect();
    let outputs: Vec<Option<f64>> = models.iter().map(|m| m.output_usd_per_mtok).collect();
    sqlx::query(include_str!("../queries/providers/insert_models.sql"))
        .bind(provider)
        .bind(names)
        .bind(inputs)
        .bind(outputs)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
