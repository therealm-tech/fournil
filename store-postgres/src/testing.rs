//! What other crates' tests reach the database with: a pool that acts as one component's
//! role, granted exactly what `fournil migrate` grants it, so that a query outside its grants
//! fails there as it would in production; and roles of their own for the tests that create
//! roles.

#![allow(
    clippy::missing_panics_doc,
    reason = "test helpers, which fail the test when the database refuses them"
)]

use std::collections::BTreeMap;
use std::time::Duration;

use domain::config::{Component, DatabaseConfig, RoleConfig};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};

use crate::roles;

/// A pool on `pool`'s database whose sessions act as `fournil_test_<component>`, granted that
/// component's tables.
pub async fn as_component(pool: &PgPool, component: Component) -> PgPool {
    let role = format!("fournil_test_{component}");
    // Roles span the server, which the tests' databases share: several tests create this one
    // at once, and all but one find it there.
    sqlx::raw_sql(AssertSqlSafe(format!(
        "DO $$ BEGIN CREATE ROLE {role} NOLOGIN; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$"
    )))
    .execute(pool)
    .await
    .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    roles::grant_tables(&mut conn, component, &role)
        .await
        .unwrap();
    let options = (*pool.connect_options())
        .clone()
        .options([("role", role.as_str())]);
    PgPoolOptions::new().connect_with(options).await.unwrap()
}

/// A pool on no server, for a test that never reaches the database: a query fails at once.
#[must_use]
pub fn unreachable() -> PgPool {
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://fournil@127.0.0.1:1/fournil")
        .unwrap()
}

/// Roles of names no other test uses, since roles span the server the tests share, dropped
/// with [`Roles::remove`].
pub struct Roles {
    users: BTreeMap<Component, String>,
}

impl Default for Roles {
    fn default() -> Self {
        Self::new()
    }
}

impl Roles {
    #[must_use]
    pub fn new() -> Self {
        let suffix = uuid::Uuid::now_v7().simple().to_string();
        let users = Component::ALL
            .into_iter()
            .map(|component| (component, format!("fournil_{}_{component}", &suffix[20..])))
            .collect();
        Self { users }
    }

    #[must_use]
    pub fn user(&self, component: Component) -> &str {
        &self.users[&component]
    }

    /// The configuration of `pool`'s database, with these roles and no passwords.
    #[must_use]
    pub fn config(&self, pool: &PgPool) -> DatabaseConfig {
        let options = pool.connect_options();
        DatabaseConfig {
            url: format!(
                "postgres://{}@{}:{}/{}",
                options.get_username(),
                options.get_host(),
                options.get_port(),
                options.get_database().unwrap()
            ),
            password_file: None,
            roles: self
                .users
                .iter()
                .map(|(component, user)| {
                    let role = RoleConfig {
                        user: Some(user.clone()),
                        password_file: None,
                    };
                    (*component, role)
                })
                .collect(),
        }
    }

    pub async fn remove(self, pool: &PgPool) {
        for user in self.users.values() {
            drop_role(pool, user).await;
        }
    }
}

pub async fn drop_role(pool: &PgPool, user: &str) {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)")
            .bind(user)
            .fetch_one(pool)
            .await
            .unwrap();
    if exists {
        sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP OWNED BY {user}; DROP ROLE {user}"
        )))
        .execute(pool)
        .await
        .unwrap();
    }
}
