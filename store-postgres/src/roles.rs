//! The role each component connects as, and the tables it reaches: `fournil migrate` creates
//! the roles it lacks, sets their passwords, and grants each its tables and nothing else.

use domain::config::Component;
use sqlx::{AssertSqlSafe, PgConnection, Postgres, Transaction};

/// Serialises two `fournil migrate` of one database that create the same roles at once.
const LOCK: i64 = 0x0066_6f75_726f_6c65;

/// The start of the comment of a role `fournil migrate` created, the database's name after it.
const TAG: &str = "fournil component of the database ";

/// Privileges on one table, as `GRANT` writes them: a column list narrows one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant {
    pub table: &'static str,
    pub privileges: &'static str,
}

const fn grant(table: &'static str, privileges: &'static str) -> Grant {
    Grant { table, privileges }
}

/// What every component reads before it starts: whether the schema is the one it expects.
pub const SCHEMA_VERSION: Grant = grant("_sqlx_migrations", "SELECT (version, success, checksum)");

const READ_WRITE: &str = "SELECT, INSERT, UPDATE, DELETE";

/// What reaches a forge through a connection, of `forge_connections`.
const SERVING: &str = "SELECT (id, workspace_id, connection_kind, web_url, app_id, recipient, \
                       encapsulated_key, ciphertext, unusable_reason)";

const UI: &[Grant] = &[
    SCHEMA_VERSION,
    grant("users", "SELECT, INSERT, UPDATE"),
    grant("identities", READ_WRITE),
    grant("api_tokens", READ_WRITE),
    grant("invitations", READ_WRITE),
    grant("password_resets", READ_WRITE),
    grant("revoked_sessions", "SELECT, INSERT, DELETE"),
    // The update alone lets the replicas skip the rows another one is deleting.
    grant(
        "counted_attempts",
        "SELECT, INSERT, DELETE, UPDATE (expires_at)",
    ),
    grant("quota_exceptions", READ_WRITE),
    grant("workspaces", READ_WRITE),
    grant("workspace_slugs", "SELECT, INSERT, UPDATE"),
    grant("workspace_members", READ_WRITE),
    grant("member_invitations", READ_WRITE),
    grant(
        "projects",
        "SELECT, INSERT, DELETE, UPDATE (display_name, is_default)",
    ),
    grant("project_repositories", "SELECT, INSERT, DELETE"),
    grant("workspace_repositories", "SELECT, INSERT, UPDATE"),
    grant("connection_repositories", "SELECT"),
    grant("model_providers", READ_WRITE),
    grant("provider_models", "SELECT, INSERT, DELETE"),
    grant("budgets", READ_WRITE),
    grant("profiles", READ_WRITE),
    grant("profile_models", "SELECT, INSERT, DELETE"),
    grant(
        "forge_connections",
        "SELECT, INSERT, DELETE, UPDATE (display_name, updated_at, recipient, encapsulated_key, \
         ciphertext, account_name, scopes, expires_at, checked_at, unusable_reason, warned_days, \
         listed_at, list_due_at)",
    ),
    grant(
        "webhooks",
        "SELECT, INSERT, DELETE, UPDATE (display_name, updated_at, recipient, encapsulated_key, \
         ciphertext, failure)",
    ),
    grant("repository_purges", "INSERT"),
    // Its publisher alone starts a request, and says how it ended.
    grant(
        "ticket_requests",
        "SELECT, DELETE, INSERT (id, workspace_id, draft)",
    ),
    grant("ticket_observations", "SELECT"),
    grant("observation_passes", "SELECT"),
    grant("event_log", "SELECT"),
    grant("run_manifests", "SELECT"),
    grant("run_state", "SELECT"),
    // Whether a run is in progress on a repository, which keeps it in its projects.
    grant(
        "runs",
        "SELECT (workspace_id, forge, repository_path, ended_at)",
    ),
];

/// The scheduler reads the workspaces before each tick, checks their forge connections again and lists what they reach,
/// records the alerts it sends for stuck tickets, its purger marks the purges done, the puller
/// beside it takes its workspaces and keeps what the forges said, it opens and closes the runs' leases, every component
/// beside it appends to the event log, which its notifier and its broker read, and its runner and
/// its publisher keep there what each run left.
const SCHEDULER: &[Grant] = &[
    SCHEMA_VERSION,
    grant("quota_exceptions", "SELECT"),
    grant("workspaces", "SELECT"),
    grant("projects", "SELECT"),
    grant("project_repositories", "SELECT"),
    grant("workspace_repositories", "SELECT, UPDATE (connection_id)"),
    grant("connection_repositories", "SELECT, INSERT, DELETE"),
    grant("budgets", "SELECT"),
    grant("profiles", "SELECT"),
    grant("profile_models", "SELECT"),
    grant(
        "model_providers",
        "SELECT, UPDATE (recipient, encapsulated_key, ciphertext, nonce)",
    ),
    grant("provider_models", "SELECT"),
    grant(
        "forge_connections",
        "SELECT, UPDATE (recipient, encapsulated_key, ciphertext, account_name, scopes, \
         expires_at, checked_at, unusable_reason, warned_days, listed_at, list_due_at)",
    ),
    grant(
        "webhooks",
        "SELECT, UPDATE (recipient, encapsulated_key, ciphertext, failure)",
    ),
    grant("repository_purges", "SELECT, UPDATE (done_at)"),
    grant("stuck_alerts", "SELECT, INSERT, UPDATE (blocked_since)"),
    grant("ticket_observations", READ_WRITE),
    grant("observation_passes", "SELECT, INSERT, UPDATE"),
    grant("repository_snapshots", READ_WRITE),
    grant("pullers", "SELECT, INSERT, DELETE, UPDATE (seen_at)"),
    grant("puller_workspaces", "SELECT, INSERT, DELETE"),
    // The scheduler files and deletes them; the publisher beside it does them.
    grant(
        "publisher_commands",
        "SELECT, INSERT, DELETE, UPDATE (finished_at, report, failure)",
    ),
    // What the publisher beside it opens for the web UI.
    grant(
        "ticket_requests",
        "SELECT, DELETE, UPDATE (started_at, opening)",
    ),
    // The scheduler files, cancels and deletes them; the runner beside it does them.
    grant(
        "runs",
        "SELECT, INSERT, DELETE, UPDATE (encapsulated_key, ciphertext, runner_id, claimed_at, \
         renewed_at, started_at, announced_at, cancel_asked_at, connection_lost, timed_out, ended_at, \
         failure)",
    ),
    // Neither `seq` nor `id`: a writer can neither choose its place nor rewrite the past.
    grant("event_log", "SELECT, INSERT (cloudevent)"),
    grant("event_cursors", "SELECT, INSERT, UPDATE (seq)"),
    grant("gateway_days", READ_WRITE),
    grant("gateway_leases", READ_WRITE),
    grant("gateway_calls", "SELECT, DELETE"),
    // Its deletion erases the run's rows of the two others.
    grant("run_manifests", "SELECT, INSERT, DELETE, UPDATE (manifest)"),
    grant("run_bundles", "SELECT, INSERT, DELETE"),
    grant("run_state", "SELECT, INSERT, DELETE"),
    grant(
        "broker_access",
        "SELECT, INSERT, DELETE, UPDATE (handed_ids)",
    ),
    // What an access hands its run as it opens.
    grant("live_messages", "SELECT"),
    // What the broker beside it does.
    grant("broker_grants", "SELECT"),
    grant("broker_messages", "SELECT"),
    grant("broker_readings", "SELECT"),
    grant("broker_events", "INSERT (cloudevent)"),
];

/// The gateway counts on the leases the scheduler opens: it neither opens one, nor changes a
/// budget, a token or where a credential goes. Of the runs, it reads which are followed alone.
const GATEWAY: &[Grant] = &[
    SCHEMA_VERSION,
    grant("gateway_days", "SELECT, UPDATE (spent_usd, reserved_usd)"),
    grant(
        "gateway_leases",
        "SELECT, UPDATE (used_tokens, used_usd, reserved_tokens, reserved_usd, calls)",
    ),
    grant("gateway_calls", READ_WRITE),
    grant("gateway_runs", "SELECT"),
];

/// The puller takes its part of the workspaces, and keeps what the forges said of their tickets:
/// it reads through which connections the workspaces manage their repositories, whose credentials it
/// opens, and none of their model providers. It can neither attach a repository nor change a
/// connection.
const PULLER: &[Grant] = &[
    SCHEMA_VERSION,
    grant("workspace_repositories", "SELECT"),
    grant("forge_connections", SERVING),
    grant("pullers", "SELECT, INSERT, DELETE, UPDATE (seen_at)"),
    grant("puller_workspaces", "SELECT, INSERT, DELETE"),
    grant("ticket_observations", READ_WRITE),
    grant("observation_passes", "SELECT, INSERT, UPDATE"),
    grant("repository_snapshots", READ_WRITE),
    grant("event_log", "SELECT (id), INSERT (cloudevent)"),
];

/// The publisher does what the scheduler files and opens the tickets the web UI asks for, and files
/// nothing itself: it reads what an author run left, and through which connections the workspaces manage their repositories, whose
/// credentials it opens. It can neither attach one nor change a connection.
const PUBLISHER: &[Grant] = &[
    SCHEMA_VERSION,
    grant(
        "publisher_commands",
        "SELECT, UPDATE (finished_at, report, failure)",
    ),
    grant(
        "ticket_requests",
        "SELECT, DELETE, UPDATE (started_at, opening)",
    ),
    grant("workspace_repositories", "SELECT"),
    grant("forge_connections", SERVING),
    grant("run_manifests", "SELECT"),
    grant("run_bundles", "SELECT"),
    grant("event_log", "SELECT (id), INSERT (cloudevent)"),
];

/// The runs reach the broker: its role reaches no table, only views of the runs in flight and of the
/// messages they may read, and one through which it logs what they post and read.
const BROKER: &[Grant] = &[
    SCHEMA_VERSION,
    grant("broker_grants", "SELECT"),
    grant("broker_messages", "SELECT"),
    grant("broker_readings", "SELECT"),
    grant("broker_events", "INSERT (cloudevent)"),
];

/// The runner claims the runs asked of it, whose credentials it alone opens, and files none. It
/// closes their leases, without reading the credential one holds, keeps what each run left, reads
/// it back to resume a session, and erases its mirrors of the repositories nobody attaches.
const RUNNER: &[Grant] = &[
    SCHEMA_VERSION,
    grant(
        "runs",
        "SELECT (run_id, workspace_id, forge, repository_path, issue, recipient, \
         encapsulated_key, ciphertext, filed_at, runner_id, claimed_at, cancel_asked_at, \
         ended_at), UPDATE (encapsulated_key, ciphertext, runner_id, claimed_at, renewed_at, \
         started_at, ended_at, failure)",
    ),
    grant(
        "workspace_repositories",
        "SELECT (workspace_id, forge, repository_path, detached_at)",
    ),
    grant("gateway_days", "SELECT, UPDATE (spent_usd, reserved_usd)"),
    grant(
        "gateway_leases",
        "SELECT (run_id, budget_usd, budget_id, budget_day, used_tokens, used_usd, \
         reserved_tokens, reserved_usd, calls, closed_at), UPDATE (used_tokens, used_usd, \
         reserved_tokens, reserved_usd, calls, closed_at), DELETE",
    ),
    grant("gateway_calls", "SELECT, DELETE"),
    grant("run_manifests", "SELECT, INSERT, UPDATE (manifest)"),
    grant("run_bundles", "SELECT, INSERT, DELETE"),
    grant("run_state", "SELECT, INSERT, DELETE"),
];

/// The tables `component` reaches, with what it may do there.
#[must_use]
pub fn grants(component: Component) -> &'static [Grant] {
    match component {
        Component::Ui => UI,
        Component::Scheduler => SCHEDULER,
        Component::Publisher => PUBLISHER,
        Component::Puller => PULLER,
        Component::Runner => RUNNER,
        Component::Broker => BROKER,
        Component::Gateway => GATEWAY,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RoleError {
    #[error(
        "the role `{0}` can do more than its grants: it {1}. Give the component a role that \
         can do nothing but log in"
    )]
    Privileged(String, String),
    #[error(
        "the role `{0}` was not created by `fournil migrate`, which sets the password of none \
         but its own: leave its `password_file` out of the configuration `fournil migrate` reads"
    )]
    Foreign(String),
    #[error(
        "every role may create {0}, so every component's role could: run `REVOKE CREATE ON {1} \
         FROM PUBLIC` as the owner"
    )]
    PublicCreate(&'static str, String),
    #[error(
        "the role `{0}` serves the database `{1}`: give the components of each database roles \
         of their own in `database.roles`"
    )]
    OtherDatabase(String, String),
    #[error("cannot create the role `{0}`, which takes CREATEROLE")]
    Create(String, #[source] sqlx::Error),
    #[error("cannot set the password of the role `{0}`: the owner needs ADMIN OPTION on it")]
    Password(String, #[source] sqlx::Error),
    #[error("cannot grant the role `{0}` its tables")]
    Grant(String, #[source] sqlx::Error),
    #[error("cannot read or lock the roles")]
    Database(#[source] sqlx::Error),
}

/// Begins the transaction in which a `fournil migrate` alone provisions and grants roles.
///
/// # Errors
///
/// The database's.
pub async fn begin(pool: &sqlx::PgPool) -> Result<Transaction<'static, Postgres>, RoleError> {
    let mut tx = pool.begin().await.map_err(RoleError::Database)?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK)
        .execute(&mut *tx)
        .await
        .map_err(RoleError::Database)?;
    Ok(tx)
}

/// Refuses a database where PUBLIC may create schemas, or objects in the schema `public`, as
/// on a cluster upgraded from PostgreSQL 14 or older: each role created here would inherit it.
///
/// # Errors
///
/// [`RoleError::PublicCreate`] naming the grant to take back.
pub async fn refuse_public_create(pool: &sqlx::PgPool) -> Result<(), RoleError> {
    let (database, on_database, on_schema): (String, bool, bool) = sqlx::query_as(
        "SELECT format('DATABASE %I', current_database()), \
         has_database_privilege('public', current_database(), 'CREATE'), \
         has_schema_privilege('public', 'public', 'CREATE')",
    )
    .fetch_one(pool)
    .await
    .map_err(RoleError::Database)?;
    if on_database {
        Err(RoleError::PublicCreate("schemas in the database", database))
    } else if on_schema {
        Err(RoleError::PublicCreate(
            "objects in the schema public",
            "SCHEMA public".to_owned(),
        ))
    } else {
        Ok(())
    }
}

/// Creates `user` as a login role unless it exists, then sets its password when one is given.
/// A role created here carries the database it serves in its comment: role names span the
/// server. A role that can do more than its grants, or that serves another database, is
/// refused; one that fournil did not create keeps its password, and only gets its grants.
///
/// # Errors
///
/// [`RoleError::Privileged`], [`RoleError::OtherDatabase`] or [`RoleError::Foreign`] for
/// such a role, or the statement the owner was not allowed.
pub async fn provision(
    conn: &mut PgConnection,
    user: &str,
    password: Option<&str>,
) -> Result<(), RoleError> {
    let identifier = quote(user);
    let verifier = password.map(verifier);
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&mut *conn)
        .await
        .map_err(RoleError::Database)?;
    let tag = format!("{TAG}{database}");
    let existing: Option<(Option<String>, Option<String>)> =
        sqlx::query_as(include_str!("../queries/roles/role.sql"))
            .bind(user)
            .fetch_optional(&mut *conn)
            .await
            .map_err(RoleError::Database)?;
    match existing {
        Some((Some(reason), _)) => return Err(RoleError::Privileged(user.to_owned(), reason)),
        Some((None, Some(comment))) if comment == tag => {
            if let Some(verifier) = verifier {
                let statement = format!("ALTER ROLE {identifier} WITH LOGIN PASSWORD {verifier}");
                execute(conn, &statement)
                    .await
                    .map_err(|error| RoleError::Password(user.to_owned(), error))?;
                tracing::info!(role = user, "role's password set");
            }
        }
        Some((None, Some(comment))) if comment.starts_with(TAG) => {
            return Err(RoleError::OtherDatabase(
                user.to_owned(),
                comment[TAG.len()..].to_owned(),
            ));
        }
        Some((None, _)) if verifier.is_some() => {
            return Err(RoleError::Foreign(user.to_owned()));
        }
        Some((None, _)) => {}
        None => {
            let password =
                verifier.map_or_else(String::new, |verifier| format!(" PASSWORD {verifier}"));
            let create = format!("CREATE ROLE {identifier} WITH LOGIN{password}");
            let comment: String =
                sqlx::query_scalar("SELECT format('COMMENT ON ROLE %I IS %L', $1::text, $2::text)")
                    .bind(user)
                    .bind(&tag)
                    .fetch_one(&mut *conn)
                    .await
                    .map_err(RoleError::Database)?;
            for statement in [create, comment] {
                execute(conn, &statement)
                    .await
                    .map_err(|error| RoleError::Create(user.to_owned(), error))?;
            }
            tracing::info!(role = user, "role created");
        }
    }
    Ok(())
}

/// Takes every privilege `user` holds on the schema's tables and sequences, then grants it
/// those of `component`.
///
/// # Errors
///
/// A statement the database refuses, such as a table the schema lacks.
pub async fn grant_tables(
    conn: &mut PgConnection,
    component: Component,
    user: &str,
) -> Result<(), RoleError> {
    let identifier = quote(user);
    let revokes = [
        format!("REVOKE ALL ON ALL TABLES IN SCHEMA public FROM {identifier}"),
        format!("REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM {identifier}"),
    ];
    let grants = grants(component).iter().map(|grant| {
        format!(
            "GRANT {} ON TABLE {} TO {identifier}",
            grant.privileges,
            quote(grant.table)
        )
    });
    for statement in revokes.into_iter().chain(grants) {
        execute(conn, &statement)
            .await
            .map_err(|error| RoleError::Grant(user.to_owned(), error))?;
    }
    tracing::debug!(role = user, %component, "role granted its tables");
    Ok(())
}

/// Runs a statement this module wrote: identifiers quoted, literals escaped, and the
/// password a verifier of base64 alone.
async fn execute(conn: &mut PgConnection, statement: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(AssertSqlSafe(statement.to_owned()))
        .execute(conn)
        .await
        .map(drop)
}

/// The password as a quoted SCRAM-SHA-256 verifier: the server stores it as is, and the
/// password itself never reaches the server's logs or `pg_stat_statements`.
fn verifier(password: &str) -> String {
    let verifier = postgres_protocol::password::scram_sha_256(password.as_bytes());
    // base64, digits, `$` and `:` only: nothing a literal needs to escape.
    debug_assert!(!verifier.contains(['\'', '\\']));
    format!("'{verifier}'")
}

/// `name` as an identifier. Role names are checked when the configuration loads, and table
/// names are this module's, but a quote costs nothing.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
mod reference;
#[cfg(test)]
mod tests;
