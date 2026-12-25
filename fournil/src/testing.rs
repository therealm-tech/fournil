//! What the tests of several modules build alike.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use domain::config::{Component, DatabaseConfig, OperatorConfig, RoleConfig};
use domain::event::{Cause, NewEvent, Source, Ticket, TicketEscalated};
use sqlx::PgPool;

/// The smallest configuration fournil reads: no forge, no project, and `database_url`.
pub fn minimal_config(state_dir: &Path, database_url: &str) -> String {
    format!(
        "state_dir = {state_dir:?}\nprojects = []\nforges = {{}}\n[database]\nurl = {database_url:?}\n"
    )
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
                forge: "github".into(),
                repository: "acme/shop".into(),
                issue,
            },
            run_id: None,
            reason: "attempts spent".into(),
        },
    )
}
