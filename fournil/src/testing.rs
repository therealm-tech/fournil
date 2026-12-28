//! What the tests of several modules build alike.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use domain::config::{Component, DatabaseConfig, OperatorConfig, RoleConfig};
use domain::connection::{ConnectionKind, CredentialFacts};
use domain::event::{Cause, NewEvent, Source, Ticket, TicketEscalated};
use domain::secret::Secret;
use sqlx::PgPool;
use store_postgres::connections::{Connection, NewConnection};
use store_postgres::credentials::{Keyring, OpeningKey};
use store_postgres::{Database, Heartbeat, InstanceLock};
use uuid::Uuid;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

/// The key every credential of a test is sealed to.
pub static OPENING: LazyLock<OpeningKey> = LazyLock::new(OpeningKey::generate);

pub fn keyring() -> Keyring {
    Keyring::new(OPENING.clone(), Vec::new(), None)
}

#[derive(Clone, Copy)]
pub struct TestWorkspace {
    pub id: Uuid,
    pub owner: Uuid,
}

pub async fn workspace(pool: &PgPool, slug: &str) -> TestWorkspace {
    let database = Database::from_pool(pool.clone());
    let owner = database
        .accounts()
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user
        .id;
    let workspaces = database.workspaces();
    let id = workspaces.create(slug, slug, owner, &[]).await.unwrap().id;
    TestWorkspace { id, owner }
}

/// A connection of the workspace to the GitLab instance at `url`, checked at noon on
/// 2026-12-20.
pub async fn gitlab(
    pool: &PgPool,
    workspace: TestWorkspace,
    url: &str,
    token: &str,
    facts: &CredentialFacts,
) -> Connection {
    let connection = NewConnection {
        name: "GitLab",
        kind: ConnectionKind::GitlabToken,
        url,
        app: None,
        credential: &Secret::new(token),
        facts,
        checked_at: "2026-12-20T12:00:00Z".parse().unwrap(),
        unusable_reason: None,
        created_by: workspace.owner,
    };
    Database::from_pool(pool.clone())
        .connections()
        .create(OPENING.sealing_key(), workspace.id, connection)
        .await
        .unwrap()
}

/// The smallest configuration fournil reads: a state directory and `database_url`.
pub fn minimal_config(state_dir: &Path, database_url: &str) -> String {
    format!("state_dir = {state_dir:?}\n[database]\nurl = {database_url:?}\n")
}

pub fn parse(text: &str) -> OperatorConfig {
    toml::from_str(text).unwrap()
}

/// `pool`'s database, which every component reaches as `pool`'s own user: the tests' server
/// trusts it, and it holds every privilege. The owner the URL names is one no component may
/// connect as, and no test migrates as.
pub fn database_of(pool: &PgPool) -> DatabaseConfig {
    let options = pool.connect_options();
    let user = options.get_username().to_owned();
    DatabaseConfig {
        url: format!(
            "postgres://fournil_test_owner@{}:{}/{}",
            options.get_host(),
            options.get_port(),
            options.get_database().unwrap()
        ),
        password_file: None,
        roles: Component::ALL
            .into_iter()
            .map(|component| {
                let role = RoleConfig {
                    user: Some(user.clone()),
                    password_file: None,
                };
                (component, role)
            })
            .collect(),
    }
}

/// The instance lock of `pool`'s database, which nobody holds.
pub async fn locked(pool: &PgPool) -> InstanceLock {
    Database::from_pool(pool.clone())
        .try_lock_instance(Heartbeat::default())
        .await
        .unwrap()
        .unwrap()
}

/// A configuration file of `database` in `dir`.
pub fn config_file(dir: &Path, database: &DatabaseConfig) -> PathBuf {
    let mut text = minimal_config(dir, &database.url);
    for (component, role) in &database.roles {
        let user = role.user.as_deref().unwrap();
        writeln!(text, "[database.roles.{component}]\nuser = {user:?}").unwrap();
    }
    let path = dir.join("fournil.toml");
    std::fs::write(&path, text).unwrap();
    path
}

/// Issue `issue` handed to a person.
pub fn escalated(issue: u64) -> NewEvent {
    NewEvent::new(
        Source::Scheduler,
        "2026-12-13T10:00:00Z".parse().unwrap(),
        &Cause::start(),
        TicketEscalated {
            ticket: Ticket {
                forge: "github.com".into(),
                repository: "acme/shop".into(),
                issue,
            },
            run_id: None,
            reason: "attempts spent".into(),
        },
    )
}
