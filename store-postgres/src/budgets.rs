//! A workspace's named budgets, in dollars, which its defaults and its profiles pick.

#[cfg(test)]
mod tests;

use domain::budget::Budget;
use domain::run::Usd;
use jiff::Timestamp;
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{Page, StoreError, StoreResult, Window, timestamp, violates};
use crate::providers::references;

/// A budget as its workspace keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredBudget {
    pub budget: Budget,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// What a budget is created with, or replaced by: one amount at least.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudgetSettings<'a> {
    pub name: &'a str,
    pub per_ticket: Option<Usd>,
    pub daily: Option<Usd>,
}

#[derive(Debug, thiserror::Error)]
pub enum BudgetError {
    #[error("another budget of the workspace has this name")]
    NameTaken,
    #[error("the defaults or a profile use this budget")]
    InUse,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<sqlx::Error> for BudgetError {
    fn from(error: sqlx::Error) -> Self {
        if violates(&error, "budgets_name") {
            Self::NameTaken
        } else if references(&error, "profiles_budget") {
            Self::InUse
        } else {
            Self::Store(StoreError(error))
        }
    }
}

#[derive(sqlx::FromRow)]
struct BudgetRow {
    id: Uuid,
    #[sqlx(rename = "budget_name")]
    name: String,
    per_ticket: Option<String>,
    daily: Option<String>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
    total: i64,
}

impl BudgetRow {
    fn into_budget(self) -> Result<StoredBudget, sqlx::Error> {
        Ok(StoredBudget {
            budget: Budget {
                id: self.id,
                name: self.name,
                per_ticket: amount(self.per_ticket)?,
                daily: amount(self.daily)?,
            },
            created_at: timestamp(self.created_at),
            updated_at: timestamp(self.updated_at),
        })
    }
}

/// An amount as `numeric` reads it.
fn numeric(amount: Option<Usd>) -> Option<String> {
    amount.map(|usd| usd.0.to_string())
}

/// An amount `numeric` wrote.
pub(crate) fn amount(text: Option<String>) -> Result<Option<Usd>, sqlx::Error> {
    text.map(|text| {
        text.parse()
            .map(Usd)
            .map_err(|_| sqlx::Error::Decode("a budget's amount does not read".into()))
    })
    .transpose()
}

/// The budgets, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Budgets {
    pool: PgPool,
}

impl Budgets {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The workspace's budgets, by name.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn budgets(
        &self,
        workspace: Uuid,
        window: Window,
    ) -> StoreResult<Page<StoredBudget>> {
        let rows = sqlx::query_as::<_, BudgetRow>(include_str!("../queries/budgets/budgets.sql"))
            .bind(workspace)
            .bind(window.limit)
            .bind(window.offset)
            .fetch_all(&self.pool)
            .await?;
        let total = rows.first().map_or(0, |row| row.total);
        let items = rows
            .into_iter()
            .map(BudgetRow::into_budget)
            .collect::<Result<_, _>>()?;
        Ok(Page { items, total })
    }

    /// # Errors
    ///
    /// The database's.
    pub async fn budget(&self, workspace: Uuid, id: Uuid) -> StoreResult<Option<StoredBudget>> {
        let row = sqlx::query_as::<_, BudgetRow>(include_str!("../queries/budgets/budget.sql"))
            .bind(workspace)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(BudgetRow::into_budget).transpose()?)
    }

    /// # Errors
    ///
    /// [`BudgetError::NameTaken`], or the database's.
    pub async fn create(
        &self,
        workspace: Uuid,
        settings: BudgetSettings<'_>,
    ) -> Result<StoredBudget, BudgetError> {
        let id = Uuid::now_v7();
        sqlx::query(include_str!("../queries/budgets/insert_budget.sql"))
            .bind(id)
            .bind(workspace)
            .bind(settings.name)
            .bind(numeric(settings.per_ticket))
            .bind(numeric(settings.daily))
            .execute(&self.pool)
            .await?;
        self.budget(workspace, id)
            .await?
            .ok_or(BudgetError::Store(StoreError(sqlx::Error::RowNotFound)))
    }

    /// Replaces the name and the amounts of the budget; `None` for one the workspace does not
    /// have.
    ///
    /// # Errors
    ///
    /// [`BudgetError::NameTaken`], or the database's.
    pub async fn replace(
        &self,
        workspace: Uuid,
        id: Uuid,
        settings: BudgetSettings<'_>,
    ) -> Result<Option<StoredBudget>, BudgetError> {
        sqlx::query(include_str!("../queries/budgets/update_budget.sql"))
            .bind(workspace)
            .bind(id)
            .bind(settings.name)
            .bind(numeric(settings.per_ticket))
            .bind(numeric(settings.daily))
            .execute(&self.pool)
            .await?;
        Ok(self.budget(workspace, id).await?)
    }

    /// Deletes the budget; one the workspace does not have changes nothing.
    ///
    /// # Errors
    ///
    /// [`BudgetError::InUse`] while the defaults or a profile pick it, or the database's.
    pub async fn delete(&self, workspace: Uuid, id: Uuid) -> Result<(), BudgetError> {
        sqlx::query(include_str!("../queries/budgets/delete_budget.sql"))
            .bind(workspace)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
