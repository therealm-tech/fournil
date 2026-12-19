//! A workspace's defaults and its profiles: the model each role runs on, by provider, and a
//! budget. The defaults give every role a model and carry the release budget; a profile sets
//! some roles' models, never the releaser's, and a budget of its own. Whether a model exists
//! and has a price is the caller's to check: the store keeps the shape.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU32;

use domain::budget::{Amount, Tokens, Unit};
use domain::run::Usd;
use jiff::Timestamp;
use sqlx::types::time::OffsetDateTime;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{Page, StoreError, StoreResult, Window, timestamp, violates};
use crate::providers::references;

/// The roles a model is chosen for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ModelRole {
    SpecCheck,
    Author,
    Reviewer,
    /// The defaults' only.
    Releaser,
}

impl ModelRole {
    pub const ALL: [Self; 4] = [
        Self::SpecCheck,
        Self::Author,
        Self::Reviewer,
        Self::Releaser,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SpecCheck => "spec_check",
            Self::Author => "author",
            Self::Reviewer => "reviewer",
            Self::Releaser => "releaser",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == value)
    }
}

/// A model of a provider of the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub provider_id: Uuid,
    pub model: String,
}

/// What a ticket may spend, its amounts all in `unit`.
#[derive(Debug, Clone, PartialEq)]
pub struct Budget {
    pub unit: Unit,
    /// Covers every attempt at a ticket.
    pub per_ticket: Amount,
    pub attempts: NonZeroU32,
    pub daily: Option<Amount>,
    pub per_milestone: Option<Amount>,
}

/// The models and the budget of the defaults or of a profile.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileSettings {
    pub budget: Budget,
    /// The most one release run may spend: the defaults' only, which they always have.
    pub per_release: Option<Amount>,
    pub models: BTreeMap<ModelRole, ModelChoice>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub id: Uuid,
    /// `None` for the defaults.
    pub name: Option<String>,
    pub settings: ProfileSettings,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("another profile of the workspace has this name")]
    NameTaken,
    #[error("a model's provider is not one of the workspace's")]
    UnknownProvider,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<sqlx::Error> for ProfileError {
    fn from(error: sqlx::Error) -> Self {
        if violates(&error, "profiles_name") {
            Self::NameTaken
        } else if references(&error, "profile_models_provider") {
            Self::UnknownProvider
        } else {
            Self::Store(StoreError(error))
        }
    }
}

#[derive(sqlx::FromRow)]
struct ProfileRow {
    id: Uuid,
    #[sqlx(rename = "profile_name")]
    name: Option<String>,
    #[sqlx(rename = "budget_unit")]
    unit: String,
    per_ticket: String,
    attempts: i32,
    daily: Option<String>,
    per_milestone: Option<String>,
    per_release: Option<String>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
    total: i64,
}

#[derive(sqlx::FromRow)]
struct ModelRow {
    profile_id: Uuid,
    #[sqlx(rename = "model_role")]
    role: String,
    provider_id: Uuid,
    #[sqlx(rename = "model_id")]
    model: String,
}

fn unit_str(unit: Unit) -> &'static str {
    match unit {
        Unit::Usd => "usd",
        Unit::Tokens => "tokens",
    }
}

/// An amount as `numeric` reads it.
fn numeric(amount: Amount) -> String {
    match amount {
        Amount::Usd(usd) => usd.0.to_string(),
        Amount::Tokens(tokens) => tokens.0.to_string(),
    }
}

fn decode(what: &str) -> sqlx::Error {
    sqlx::Error::Decode(format!("a profile's {what} does not read").into())
}

/// An amount `numeric` wrote, in `unit`.
fn amount(unit: Unit, text: &str) -> Result<Amount, sqlx::Error> {
    match unit {
        Unit::Usd => text
            .parse()
            .map(|usd| Amount::Usd(Usd(usd)))
            .map_err(|_| decode("amount")),
        Unit::Tokens => text
            .parse()
            .map(|tokens| Amount::Tokens(Tokens(tokens)))
            .map_err(|_| decode("amount")),
    }
}

impl ProfileRow {
    fn into_profile(
        self,
        models: BTreeMap<ModelRole, ModelChoice>,
    ) -> Result<(Profile, i64), sqlx::Error> {
        let unit = match self.unit.as_str() {
            "tokens" => Unit::Tokens,
            _ => Unit::Usd,
        };
        let optional = |text: Option<String>| text.map(|t| amount(unit, &t)).transpose();
        let attempts = u32::try_from(self.attempts)
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or_else(|| decode("attempts"))?;
        let profile = Profile {
            id: self.id,
            name: self.name,
            settings: ProfileSettings {
                budget: Budget {
                    unit,
                    per_ticket: amount(unit, &self.per_ticket)?,
                    attempts,
                    daily: optional(self.daily)?,
                    per_milestone: optional(self.per_milestone)?,
                },
                per_release: optional(self.per_release)?,
                models,
            },
            created_at: timestamp(self.created_at),
            updated_at: timestamp(self.updated_at),
        };
        Ok((profile, self.total))
    }
}

/// The defaults and the profiles, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Profiles {
    pool: PgPool,
}

impl Profiles {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The workspace's defaults; `None` until they are first set.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn defaults(&self, workspace: Uuid) -> StoreResult<Option<Profile>> {
        let row = sqlx::query_as::<_, ProfileRow>(include_str!("../queries/profiles/defaults.sql"))
            .bind(workspace)
            .fetch_optional(&self.pool)
            .await?;
        Ok(self.assemble(row.into_iter().collect()).await?.0.pop())
    }

    /// Replaces the workspace's defaults, which it then has one of.
    ///
    /// # Errors
    ///
    /// [`ProfileError::UnknownProvider`], or the database's.
    pub async fn set_defaults(
        &self,
        workspace: Uuid,
        settings: &ProfileSettings,
    ) -> Result<Profile, ProfileError> {
        let budget = &settings.budget;
        let mut tx = self.pool.begin().await.map_err(StoreError)?;
        let id: Uuid = sqlx::query_scalar(include_str!("../queries/profiles/upsert_defaults.sql"))
            .bind(Uuid::now_v7())
            .bind(workspace)
            .bind(unit_str(budget.unit))
            .bind(numeric(budget.per_ticket))
            .bind(attempts(budget.attempts))
            .bind(budget.daily.map(numeric))
            .bind(budget.per_milestone.map(numeric))
            .bind(settings.per_release.map(numeric))
            .fetch_one(&mut *tx)
            .await?;
        replace_models(&mut tx, workspace, id, &settings.models).await?;
        tx.commit().await?;
        self.defaults(workspace)
            .await?
            .ok_or(ProfileError::Store(StoreError(sqlx::Error::RowNotFound)))
    }

    /// The workspace's profiles, the defaults left out, by name.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn profiles(&self, workspace: Uuid, window: Window) -> StoreResult<Page<Profile>> {
        let rows =
            sqlx::query_as::<_, ProfileRow>(include_str!("../queries/profiles/profiles.sql"))
                .bind(workspace)
                .bind(window.limit)
                .bind(window.offset)
                .fetch_all(&self.pool)
                .await?;
        let (items, total) = self.assemble(rows).await?;
        Ok(Page { items, total })
    }

    /// # Errors
    ///
    /// The database's.
    pub async fn profile(&self, workspace: Uuid, name: &str) -> StoreResult<Option<Profile>> {
        let row = sqlx::query_as::<_, ProfileRow>(include_str!("../queries/profiles/profile.sql"))
            .bind(workspace)
            .bind(name)
            .fetch_optional(&self.pool)
            .await?;
        Ok(self.assemble(row.into_iter().collect()).await?.0.pop())
    }

    /// Creates the profile `name`, which it keeps.
    ///
    /// # Errors
    ///
    /// [`ProfileError::NameTaken`], [`ProfileError::UnknownProvider`], or the database's.
    pub async fn create(
        &self,
        workspace: Uuid,
        name: &str,
        settings: &ProfileSettings,
    ) -> Result<Profile, ProfileError> {
        let budget = &settings.budget;
        let mut tx = self.pool.begin().await.map_err(StoreError)?;
        let id: Uuid = sqlx::query_scalar(include_str!("../queries/profiles/insert_profile.sql"))
            .bind(Uuid::now_v7())
            .bind(workspace)
            .bind(name)
            .bind(unit_str(budget.unit))
            .bind(numeric(budget.per_ticket))
            .bind(attempts(budget.attempts))
            .bind(budget.daily.map(numeric))
            .bind(budget.per_milestone.map(numeric))
            .fetch_one(&mut *tx)
            .await?;
        replace_models(&mut tx, workspace, id, &settings.models).await?;
        tx.commit().await?;
        self.profile(workspace, name)
            .await?
            .ok_or(ProfileError::Store(StoreError(sqlx::Error::RowNotFound)))
    }

    /// Replaces the models and the budget of the profile `name`; `None` for a profile the
    /// workspace does not have.
    ///
    /// # Errors
    ///
    /// [`ProfileError::UnknownProvider`], or the database's.
    pub async fn replace(
        &self,
        workspace: Uuid,
        name: &str,
        settings: &ProfileSettings,
    ) -> Result<Option<Profile>, ProfileError> {
        let budget = &settings.budget;
        let mut tx = self.pool.begin().await.map_err(StoreError)?;
        let id: Option<Uuid> =
            sqlx::query_scalar(include_str!("../queries/profiles/update_profile.sql"))
                .bind(workspace)
                .bind(name)
                .bind(unit_str(budget.unit))
                .bind(numeric(budget.per_ticket))
                .bind(attempts(budget.attempts))
                .bind(budget.daily.map(numeric))
                .bind(budget.per_milestone.map(numeric))
                .fetch_optional(&mut *tx)
                .await?;
        let Some(id) = id else {
            return Ok(None);
        };
        replace_models(&mut tx, workspace, id, &settings.models).await?;
        tx.commit().await?;
        Ok(self.profile(workspace, name).await?)
    }

    /// Deletes the profile `name`; one the workspace does not have changes nothing.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn delete(&self, workspace: Uuid, name: &str) -> StoreResult<()> {
        sqlx::query(include_str!("../queries/profiles/delete_profile.sql"))
            .bind(workspace)
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The profiles of `rows` with their models, and how many the whole collection holds.
    async fn assemble(&self, rows: Vec<ProfileRow>) -> StoreResult<(Vec<Profile>, i64)> {
        let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
        let mut chosen: HashMap<Uuid, BTreeMap<ModelRole, ModelChoice>> = HashMap::new();
        let models = sqlx::query_as::<_, ModelRow>(include_str!("../queries/profiles/models.sql"))
            .bind(&ids)
            .fetch_all(&self.pool)
            .await?;
        for row in models {
            let role = ModelRole::parse(&row.role).ok_or_else(|| decode("role"))?;
            chosen.entry(row.profile_id).or_default().insert(
                role,
                ModelChoice {
                    provider_id: row.provider_id,
                    model: row.model,
                },
            );
        }
        let mut total = 0;
        let mut profiles = Vec::with_capacity(rows.len());
        for row in rows {
            let models = chosen.remove(&row.id).unwrap_or_default();
            let (profile, count) = row.into_profile(models)?;
            total = count;
            profiles.push(profile);
        }
        Ok((profiles, total))
    }
}

fn attempts(attempts: NonZeroU32) -> i32 {
    i32::try_from(attempts.get()).unwrap_or(i32::MAX)
}

async fn replace_models(
    tx: &mut Transaction<'static, Postgres>,
    workspace: Uuid,
    profile: Uuid,
    models: &BTreeMap<ModelRole, ModelChoice>,
) -> Result<(), sqlx::Error> {
    sqlx::query(include_str!("../queries/profiles/delete_models.sql"))
        .bind(profile)
        .execute(&mut **tx)
        .await?;
    if models.is_empty() {
        return Ok(());
    }
    let roles: Vec<&str> = models.keys().map(|role| role.as_str()).collect();
    let providers: Vec<Uuid> = models.values().map(|c| c.provider_id).collect();
    let names: Vec<&str> = models.values().map(|c| c.model.as_str()).collect();
    sqlx::query(include_str!("../queries/profiles/insert_models.sql"))
        .bind(workspace)
        .bind(profile)
        .bind(roles)
        .bind(providers)
        .bind(names)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
