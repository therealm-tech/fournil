//! fournil's PostgreSQL database: the connection the operator configures, the migrations
//! applied when it opens, the lock that keeps a single `fournil standalone` active, the accounts
//! of the people who sign in to `fournil ui`, their workspaces, each workspace's model
//! providers, defaults and profiles, and the purges a deleted workspace leaves.

pub mod accounts;
pub mod credentials;
mod lock;
pub mod profiles;
pub mod providers;
pub mod purges;
pub mod workspaces;

use std::path::PathBuf;
use std::str::FromStr;

use domain::config::DatabaseConfig;
use sqlx::PgPool;
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub use lock::{Heartbeat, InstanceLock, Lease, LockError};

pub static MIGRATOR: Migrator = sqlx::migrate!();

const APPLICATION_NAME: &str = "fournil";

#[derive(Debug, thiserror::Error)]
pub enum DatabaseError {
    #[error("the database URL is not valid")]
    Url(#[source] sqlx::Error),
    #[error("the database URL carries a password: put it in `database.password_file`")]
    PasswordInUrl,
    #[error("cannot read the database password file {path}")]
    PasswordFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot connect to the database")]
    Connect(#[source] sqlx::Error),
    #[error("cannot apply the database migrations")]
    Migrate(#[source] sqlx::migrate::MigrateError),
}

/// The database, migrated to the schema this build expects.
#[derive(Debug, Clone)]
pub struct Database {
    pool: PgPool,
}

impl Database {
    /// Connects to the configured database, then applies the migrations it lacks. Two
    /// instances starting together migrate one after the other: sqlx holds a lock of its own
    /// while it migrates.
    ///
    /// # Errors
    ///
    /// A URL that does not parse or carries a password, a password file that cannot be read,
    /// a server that cannot be reached or refuses the credentials, a migration that fails.
    pub async fn connect(config: &DatabaseConfig) -> Result<Self, DatabaseError> {
        let options = connect_options(config)?;
        let pool = PgPoolOptions::new()
            .connect_with(options)
            .await
            .map_err(DatabaseError::Connect)?;
        let database = Self::migrate(pool).await?;
        tracing::info!(
            migrations = MIGRATOR.iter().count(),
            "database connected and migrated"
        );
        Ok(database)
    }

    /// Applies the migrations `pool`'s database lacks.
    ///
    /// # Errors
    ///
    /// A migration that fails, or one already applied that this build no longer knows or
    /// knows changed.
    pub async fn migrate(pool: PgPool) -> Result<Self, DatabaseError> {
        MIGRATOR.run(&pool).await.map_err(DatabaseError::Migrate)?;
        Ok(Self { pool })
    }

    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The server's host and port, unless it is reached through a Unix socket.
    #[must_use]
    pub fn address(&self) -> Option<(String, u16)> {
        server_address(&self.pool.connect_options())
    }

    #[must_use]
    pub fn accounts(&self) -> accounts::Accounts {
        accounts::Accounts::new(self.pool.clone())
    }

    #[must_use]
    pub fn workspaces(&self) -> workspaces::Workspaces {
        workspaces::Workspaces::new(self.pool.clone())
    }

    #[must_use]
    pub fn providers(&self) -> providers::ModelProviders {
        providers::ModelProviders::new(self.pool.clone())
    }

    #[must_use]
    pub fn profiles(&self) -> profiles::Profiles {
        profiles::Profiles::new(self.pool.clone())
    }

    #[must_use]
    pub fn purges(&self) -> purges::Purges {
        purges::Purges::new(self.pool.clone())
    }

    /// Takes the instance lock on a connection of its own, kept apart from the pool.
    ///
    /// # Errors
    ///
    /// [`LockError::Held`] when another instance holds it, or the connection's error.
    pub async fn lock_instance(&self, heartbeat: Heartbeat) -> Result<InstanceLock, LockError> {
        InstanceLock::acquire((*self.pool.connect_options()).clone(), heartbeat).await
    }
}

fn connect_options(config: &DatabaseConfig) -> Result<PgConnectOptions, DatabaseError> {
    if has_password(&config.url) {
        return Err(DatabaseError::PasswordInUrl);
    }
    let mut options = PgConnectOptions::from_str(&config.url)
        .map_err(DatabaseError::Url)?
        .application_name(APPLICATION_NAME);
    if let Some(path) = &config.password_file {
        let password =
            std::fs::read_to_string(path).map_err(|source| DatabaseError::PasswordFile {
                path: path.clone(),
                source,
            })?;
        options = options.password(password.trim());
    }
    Ok(options)
}

fn server_address(options: &PgConnectOptions) -> Option<(String, u16)> {
    options
        .get_socket()
        .is_none()
        .then(|| (options.get_host().to_owned(), options.get_port()))
}

/// Whether the URL holds a password, in its user info or as a `password` parameter.
fn has_password(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let (location, query) = rest.split_once('?').unwrap_or((rest, ""));
    let authority = location.split('/').next().unwrap_or_default();
    let in_user_info = authority
        .rsplit_once('@')
        .is_some_and(|(user_info, _)| user_info.contains(':'));
    in_user_info || query.split('&').any(|pair| pair.starts_with("password="))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(url: &str) -> DatabaseConfig {
        DatabaseConfig {
            url: url.to_owned(),
            password_file: None,
        }
    }

    #[test]
    fn reads_the_server_and_the_user_from_the_url() {
        let config = config("postgres://fournil@db.example:6432/factory?sslmode=require");

        let options = connect_options(&config).unwrap();

        assert_eq!(options.get_host(), "db.example");
        assert_eq!(options.get_port(), 6432);
        assert_eq!(options.get_username(), "fournil");
        assert_eq!(options.get_database(), Some("factory"));
        assert_eq!(options.get_application_name(), Some("fournil"));
    }

    #[test]
    fn gives_the_server_s_address() {
        let options = connect_options(&config("postgres://fournil@db.example:6432/f")).unwrap();

        let address = server_address(&options);

        assert_eq!(address, Some(("db.example".to_owned(), 6432)));
    }

    #[test]
    fn gives_no_address_for_a_unix_socket() {
        let options = connect_options(&config(
            "postgres://fournil@localhost/f?host=/run/postgresql",
        ))
        .unwrap();

        let address = server_address(&options);

        assert_eq!(address, None);
    }

    #[test]
    fn refuses_a_password_in_the_url() {
        for url in [
            "postgres://fournil:hunter2@db.example/fournil",
            "postgres://fournil@db.example/fournil?sslmode=require&password=hunter2",
        ] {
            let options = connect_options(&config(url));

            assert!(
                matches!(options, Err(DatabaseError::PasswordInUrl)),
                "{url}: {options:?}"
            );
        }
    }

    #[test]
    fn accepts_a_url_whose_query_holds_a_colon_and_an_at_sign() {
        let config = config("postgres://fournil@db.example/fournil?options=-c%20a:b@c");

        let options = connect_options(&config);

        assert!(options.is_ok(), "{options:?}");
    }

    #[test]
    fn names_the_password_file_it_cannot_read() {
        let config = DatabaseConfig {
            password_file: Some(PathBuf::from("/nonexistent/postgres-password")),
            ..config("postgres://fournil@db.example/fournil")
        };

        let options = connect_options(&config);

        assert!(
            matches!(&options, Err(DatabaseError::PasswordFile { path, .. })
                if path.ends_with("postgres-password")),
            "{options:?}"
        );
    }

    #[sqlx::test(migrations = false)]
    async fn applies_every_migration_to_an_empty_database(pool: PgPool) {
        let database = Database::migrate(pool).await.unwrap();

        let applied: i64 =
            sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
                .fetch_one(database.pool())
                .await
                .unwrap();
        assert_eq!(applied, i64::try_from(MIGRATOR.iter().count()).unwrap());
    }

    #[sqlx::test]
    async fn migrates_a_database_already_up_to_date(pool: PgPool) {
        let migrated = Database::migrate(pool).await;

        assert!(migrated.is_ok(), "{migrated:?}");
    }
}
