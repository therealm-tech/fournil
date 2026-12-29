//! fournil's PostgreSQL database: the connection the operator configures, the migrations
//! `fournil migrate` applies and the role each component connects as, the lock that keeps a
//! single scheduler active, the accounts of the people who sign in to `fournil ui`, their
//! workspaces, each workspace's model providers, defaults and profiles, its forge connections,
//! webhooks and repositories, the purges a deleted workspace leaves, the alerts sent for stuck tickets, what the
//! forges last said of each ticket and of each repository, what the scheduler asks of the
//! publishers, the event log, what each run left, the leases of the runs in flight at the model
//! gateway, their accesses to the broker, and what the UI's replicas count together.

pub mod accounts;
pub mod artifacts;
pub mod broker;
pub mod budgets;
pub mod commands;
pub mod connections;
pub mod credentials;
pub mod event_log;
pub mod leases;
pub mod limits;
mod lock;
pub mod observations;
pub mod profiles;
pub mod projects;
pub mod providers;
pub mod pullers;
pub mod purges;
pub mod quotas;
pub mod repositories;
pub mod resealing;
pub mod roles;
pub mod runs;
pub mod schema;
pub mod snapshots;
pub mod stuck_alerts;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod ticket_requests;
mod turns;
pub mod wakeups;
pub mod webhooks;
pub mod workspaces;

use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use domain::config::{Component, DatabaseConfig};
use serde_json::Value;
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, PgPool};
use tokio_util::sync::CancellationToken;

pub use lock::{Heartbeat, InstanceLock, Lease, LockError};
pub use roles::RoleError;
pub use schema::SchemaError;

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
    #[error("the database password file {0} is empty")]
    EmptyPasswordFile(PathBuf),
    #[error(
        "the database server runs PostgreSQL {0}: `fournil migrate` needs 16 or later, whose \
         CREATEROLE reaches only the roles it created"
    )]
    ServerVersion(String),
    #[error("cannot connect to the database as `{user}`")]
    Connect {
        user: String,
        #[source]
        source: sqlx::Error,
    },
    #[error("the database is not ready for `{user}`")]
    Schema {
        user: String,
        #[source]
        source: SchemaError,
    },
    #[error("cannot apply the database migrations")]
    Migrate(#[source] sqlx::migrate::MigrateError),
    #[error(
        "`database.roles` gives the {0} the owner's role `{1}`: only `fournil migrate` connects \
         as the owner"
    )]
    OwnerRole(Component, String),
    #[error(transparent)]
    Role(#[from] RoleError),
}

/// The database, as one component's role reaches it.
#[derive(Debug, Clone)]
pub struct Database {
    pool: PgPool,
}

impl Database {
    /// Connects as `component`'s role, then checks that the database holds the schema this
    /// build expects.
    ///
    /// # Errors
    ///
    /// A URL that does not parse or carries a password, a password file that cannot be read,
    /// a server that cannot be reached or refuses the credentials, a schema `fournil migrate`
    /// did not bring to this build's.
    pub async fn connect(
        config: &DatabaseConfig,
        component: Component,
    ) -> Result<Self, DatabaseError> {
        let role = config.role(component);
        let options = connect_options(&config.url, role.password_file.as_deref())?;
        if role.user == options.get_username() {
            return Err(DatabaseError::OwnerRole(component, role.user));
        }
        let mut options = options.username(&role.user);
        if component == Component::Scheduler {
            // The broker's role locks the row of a run as it logs its messages: taken over, it could
            // hold one for good, and with it whoever stops or ends that run.
            options = options.options([("lock_timeout", "10s")]);
        }
        let pool = connect(options).await?;
        schema::check(&pool, &MIGRATOR)
            .await
            .map_err(|source| DatabaseError::Schema {
                user: role.user.clone(),
                source,
            })?;
        tracing::info!(role = role.user, %component, "database connected");
        Ok(Self { pool })
    }

    /// The database `pool` reaches, as whoever it connects as.
    #[must_use]
    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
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
    pub fn repositories(&self) -> repositories::Repositories {
        repositories::Repositories::new(self.pool.clone())
    }

    #[must_use]
    pub fn projects(&self) -> projects::Projects {
        projects::Projects::new(self.pool.clone())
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
    pub fn budgets(&self) -> budgets::Budgets {
        budgets::Budgets::new(self.pool.clone())
    }

    #[must_use]
    pub fn quotas(&self) -> quotas::Quotas {
        quotas::Quotas::new(self.pool.clone())
    }

    #[must_use]
    pub fn connections(&self) -> connections::ForgeConnections {
        connections::ForgeConnections::new(self.pool.clone())
    }

    #[must_use]
    pub fn webhooks(&self) -> webhooks::Webhooks {
        webhooks::Webhooks::new(self.pool.clone())
    }

    #[must_use]
    pub fn artifacts(&self) -> artifacts::PgArtifactStore {
        artifacts::PgArtifactStore::new(self.pool.clone())
    }

    #[must_use]
    pub fn event_log(&self) -> event_log::PgEventLog {
        event_log::PgEventLog::new(self.pool.clone())
    }

    #[must_use]
    pub fn broker(&self) -> broker::Broker {
        broker::Broker::new(self.pool.clone())
    }

    #[must_use]
    pub fn observations(&self) -> observations::Observations {
        observations::Observations::new(self.pool.clone())
    }

    /// A new puller among those that share the workspaces.
    #[must_use]
    pub fn share(&self) -> pullers::Share {
        pullers::Share::new(self.pool.clone())
    }

    #[must_use]
    pub fn snapshots(&self) -> snapshots::Snapshots {
        snapshots::Snapshots::new(self.pool.clone())
    }

    #[must_use]
    pub fn commands(&self) -> commands::Commands {
        commands::Commands::new(self.pool.clone())
    }

    #[must_use]
    pub fn ticket_requests(&self) -> ticket_requests::TicketRequests {
        ticket_requests::TicketRequests::new(self.pool.clone())
    }

    #[must_use]
    pub fn runs(&self) -> runs::Runs {
        runs::Runs::new(self.pool.clone())
    }

    #[must_use]
    pub fn purges(&self) -> purges::Purges {
        purges::Purges::new(self.pool.clone())
    }

    #[must_use]
    pub fn stuck_alerts(&self) -> stuck_alerts::StuckAlerts {
        stuck_alerts::StuckAlerts::new(self.pool.clone())
    }

    #[must_use]
    pub fn leases(&self) -> leases::Leases {
        leases::Leases::new(self.pool.clone())
    }

    /// Takes the instance lock, on a connection of its own, kept apart from the pool; `None` when
    /// another instance holds it.
    ///
    /// # Errors
    ///
    /// A database that cannot be asked.
    pub async fn try_lock_instance(
        &self,
        heartbeat: Heartbeat,
    ) -> Result<Option<InstanceLock>, LockError> {
        InstanceLock::try_acquire((*self.pool.connect_options()).clone(), heartbeat).await
    }

    /// Takes the instance lock once the instance that holds it stops; `None` when `stop` is
    /// cancelled first.
    pub async fn wait_for_instance_lock(
        &self,
        heartbeat: Heartbeat,
        stop: &CancellationToken,
    ) -> Option<InstanceLock> {
        InstanceLock::wait((*self.pool.connect_options()).clone(), heartbeat, stop).await
    }
}

/// Connects as the owner of `config.url`, applies the migrations the database lacks, then
/// gives each component its role: created when missing, its password set from its file, and
/// granted its tables and nothing else. Two `fournil migrate` started together wait for each
/// other.
///
/// # Errors
///
/// What keeps the owner from connecting, a migration that fails or that this build no longer
/// knows, a component configured with the owner's role, a role file that cannot be read, or a
/// role the owner cannot create, change or grant.
pub async fn migrate(config: &DatabaseConfig) -> Result<(), DatabaseError> {
    // sqlx logs every statement, a slow one even at `info`: the roles' password verifiers stay
    // out of the logs.
    let options =
        connect_options(&config.url, config.password_file.as_deref())?.disable_statement_logging();
    let pool = connect(options).await?;
    let migrated = migrate_with(&pool, config).await;
    pool.close().await;
    migrated
}

/// [`migrate`] on a pool that connects as the owner.
///
/// # Errors
///
/// As [`migrate`]'s, past the connection.
pub async fn migrate_with(pool: &PgPool, config: &DatabaseConfig) -> Result<(), DatabaseError> {
    let owner = pool.connect_options().get_username().to_owned();
    let mut roles = Vec::new();
    for component in Component::ALL {
        let role = config.role(component);
        if role.user == owner {
            return Err(DatabaseError::OwnerRole(component, role.user));
        }
        let password = role
            .password_file
            .as_deref()
            .map(read_password)
            .transpose()?;
        roles.push((component, role.user, password));
    }
    check_version(pool).await?;
    roles::refuse_public_create(pool).await?;
    MIGRATOR.run(pool).await.map_err(DatabaseError::Migrate)?;
    tracing::info!(migrations = MIGRATOR.iter().count(), "database migrated");
    let mut tx = roles::begin(pool).await?;
    for (component, user, password) in &roles {
        roles::provision(&mut tx, user, password.as_deref()).await?;
        roles::grant_tables(&mut tx, *component, user).await?;
    }
    tx.commit()
        .await
        .map_err(|error| DatabaseError::Role(RoleError::Database(error)))?;
    tracing::info!(roles = roles.len(), "roles granted their tables");
    Ok(())
}

/// The document without the NUL that PostgreSQL's `jsonb` refuses: one in what an agent wrote
/// would keep the whole document out of the database.
fn storable(value: Value) -> Value {
    match value {
        Value::String(text) if text.contains('\0') => Value::String(text.replace('\0', "\u{FFFD}")),
        Value::Array(items) => items.into_iter().map(storable).collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(name, value)| (name, storable(value)))
            .collect(),
        other => other,
    }
}

/// The bytes of `document` once written, counted without writing it.
fn size(document: &Value) -> Result<usize, sqlx::Error> {
    let mut count = Count(0);
    serde_json::to_writer(&mut count, document)
        .map_err(|error| sqlx::Error::Encode(error.into()))?;
    Ok(count.0)
}

struct Count(usize);

impl io::Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn check_version(pool: &PgPool) -> Result<(), DatabaseError> {
    let (number, shown): (String, String) = sqlx::query_as(
        "SELECT current_setting('server_version_num'), current_setting('server_version')",
    )
    .fetch_one(pool)
    .await
    .map_err(|error| DatabaseError::Role(RoleError::Database(error)))?;
    if supported(&number) {
        Ok(())
    } else {
        Err(DatabaseError::ServerVersion(shown))
    }
}

/// Whether `server_version_num` is PostgreSQL 16 or later.
fn supported(server_version_num: &str) -> bool {
    server_version_num
        .parse::<u32>()
        .is_ok_and(|number| number >= 160_000)
}

async fn connect(options: PgConnectOptions) -> Result<PgPool, DatabaseError> {
    let user = options.get_username().to_owned();
    PgPoolOptions::new()
        .connect_with(options)
        .await
        .map_err(|source| DatabaseError::Connect { user, source })
}

/// How to connect as `pool` does, but with each statement ended by the server after `limit`, and
/// each transaction idle that long.
pub(crate) fn limited_options(pool: &PgPool, limit: Duration) -> PgConnectOptions {
    let limit_ms = limit.as_millis().to_string();
    (*pool.connect_options()).clone().options([
        ("statement_timeout", limit_ms.as_str()),
        ("lock_timeout", limit_ms.as_str()),
        ("idle_in_transaction_session_timeout", limit_ms.as_str()),
    ])
}

fn connect_options(
    url: &str,
    password_file: Option<&Path>,
) -> Result<PgConnectOptions, DatabaseError> {
    if has_password(url) {
        return Err(DatabaseError::PasswordInUrl);
    }
    let mut options = PgConnectOptions::from_str(url)
        .map_err(DatabaseError::Url)?
        .application_name(APPLICATION_NAME);
    if let Some(path) = password_file {
        options = options.password(&read_password(path)?);
    }
    Ok(options)
}

fn read_password(path: &Path) -> Result<String, DatabaseError> {
    let password = std::fs::read_to_string(path)
        .map(|password| password.trim().to_owned())
        .map_err(|source| DatabaseError::PasswordFile {
            path: path.to_owned(),
            source,
        })?;
    if password.is_empty() {
        return Err(DatabaseError::EmptyPasswordFile(path.to_owned()));
    }
    Ok(password)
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

    #[test]
    fn reads_the_server_and_the_user_from_the_url() {
        let url = "postgres://fournil@db.example:6432/factory?sslmode=require";

        let options = connect_options(url, None).unwrap();

        assert_eq!(options.get_host(), "db.example");
        assert_eq!(options.get_port(), 6432);
        assert_eq!(options.get_username(), "fournil");
        assert_eq!(options.get_database(), Some("factory"));
        assert_eq!(options.get_application_name(), Some("fournil"));
    }

    #[test]
    fn gives_the_server_s_address() {
        let options = connect_options("postgres://fournil@db.example:6432/f", None).unwrap();

        let address = server_address(&options);

        assert_eq!(address, Some(("db.example".to_owned(), 6432)));
    }

    #[test]
    fn gives_no_address_for_a_unix_socket() {
        let options =
            connect_options("postgres://fournil@localhost/f?host=/run/postgresql", None).unwrap();

        let address = server_address(&options);

        assert_eq!(address, None);
    }

    #[test]
    fn refuses_a_password_in_the_url() {
        for url in [
            "postgres://fournil:hunter2@db.example/fournil",
            "postgres://fournil@db.example/fournil?sslmode=require&password=hunter2",
        ] {
            let options = connect_options(url, None);

            assert!(
                matches!(options, Err(DatabaseError::PasswordInUrl)),
                "{url}: {options:?}"
            );
        }
    }

    #[test]
    fn accepts_a_url_whose_query_holds_a_colon_and_an_at_sign() {
        let url = "postgres://fournil@db.example/fournil?options=-c%20a:b@c";

        let options = connect_options(url, None);

        assert!(options.is_ok(), "{options:?}");
    }

    #[test]
    fn names_the_password_file_it_cannot_read() {
        let file = Path::new("/nonexistent/postgres-password");

        let options = connect_options("postgres://fournil@db.example/fournil", Some(file));

        assert!(
            matches!(&options, Err(DatabaseError::PasswordFile { path, .. })
                if path.ends_with("postgres-password")),
            "{options:?}"
        );
    }

    #[test]
    fn refuses_an_empty_password_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("postgres-password");
        std::fs::write(&file, "\n").unwrap();

        let password = read_password(&file);

        assert!(
            matches!(&password, Err(DatabaseError::EmptyPasswordFile(path)) if *path == file),
            "{:?}",
            password.err()
        );
    }

    #[test]
    fn migrates_postgresql_16_and_later_only() {
        let cases = [
            ("150013", false),
            ("160000", true),
            ("190000", true),
            ("", false),
        ];

        for (number, expected) in cases {
            let migrates = supported(number);

            assert_eq!(migrates, expected, "{number}");
        }
    }

    #[test]
    fn reads_a_password_without_its_trailing_newline() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("postgres-password");
        std::fs::write(&file, "hunter2\n").unwrap();

        let password = read_password(&file);

        assert_eq!(password.unwrap(), "hunter2");
    }

    fn component_config(pool: &PgPool, component: Component) -> DatabaseConfig {
        let options = pool.connect_options();
        DatabaseConfig {
            url: format!(
                "postgres://fournil_test_owner@{}:{}/{}",
                options.get_host(),
                options.get_port(),
                options.get_database().unwrap()
            ),
            password_file: None,
            roles: [(
                component,
                domain::config::RoleConfig {
                    user: Some(options.get_username().to_owned()),
                    password_file: None,
                },
            )]
            .into(),
        }
    }

    #[tokio::test]
    async fn refuses_to_connect_a_component_as_the_owner() {
        let config = DatabaseConfig {
            url: "postgres://fournil@localhost/fournil".to_owned(),
            password_file: None,
            roles: [(
                Component::Ui,
                domain::config::RoleConfig {
                    user: Some("fournil".to_owned()),
                    password_file: None,
                },
            )]
            .into(),
        };

        let connected = Database::connect(&config, Component::Ui).await;

        assert!(
            matches!(&connected, Err(DatabaseError::OwnerRole(Component::Ui, user)) if user == "fournil"),
            "{connected:?}"
        );
    }

    #[sqlx::test(migrations = false)]
    async fn refuses_to_start_on_a_database_migrate_has_not_brought_up_to_date(pool: PgPool) {
        let config = component_config(&pool, Component::Ui);

        let connected = Database::connect(&config, Component::Ui).await;

        assert!(
            matches!(
                &connected,
                Err(DatabaseError::Schema {
                    source: SchemaError::Behind(_),
                    ..
                })
            ),
            "{connected:?}"
        );
    }
}
