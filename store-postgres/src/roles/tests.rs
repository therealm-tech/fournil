use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};

use super::*;
use crate::testing::{Roles, drop_role};
use crate::{DatabaseError, migrate_with};

/// A pool that logs in as `user`: the tests' server trusts every connection.
async fn log_in(pool: &PgPool, user: &str) -> PgPool {
    let options = (*pool.connect_options()).clone().username(user);
    PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap()
}

/// The verifier PostgreSQL keeps for `user`'s password.
async fn stored_password(pool: &PgPool, user: &str) -> Option<String> {
    sqlx::query_scalar("SELECT rolpassword FROM pg_authid WHERE rolname = $1")
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A statement outside `component`'s grants.
fn forbidden(component: Component) -> &'static str {
    match component {
        Component::Ui => "SELECT id FROM repository_purges",
        Component::Scheduler => "UPDATE repository_purges SET workspace_id = id",
        Component::Puller | Component::Publisher => "SELECT ciphertext FROM model_providers",
        Component::Runner => "SELECT id FROM workspaces",
        Component::Broker => "SELECT cloudevent FROM event_log",
        Component::Gateway => "UPDATE gateway_leases SET budget_usd = NULL",
    }
}

#[sqlx::test(migrations = false)]
async fn migrates_an_empty_database_and_creates_a_role_for_every_component(pool: PgPool) {
    let roles = Roles::new();

    let migrated = migrate_with(&pool, &roles.config(&pool)).await;

    assert!(migrated.is_ok(), "{migrated:?}");
    let checked = crate::schema::check(&pool, &crate::MIGRATOR).await;
    assert!(checked.is_ok(), "{checked:?}");
    for component in Component::ALL {
        let user = roles.user(component);
        let can_log_in: Option<bool> =
            sqlx::query_scalar("SELECT rolcanlogin FROM pg_roles WHERE rolname = $1")
                .bind(user)
                .fetch_optional(&pool)
                .await
                .unwrap();
        assert_eq!(can_log_in, Some(true), "{component}");
    }
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn lets_each_role_read_the_schema_version(pool: PgPool) {
    let roles = Roles::new();
    migrate_with(&pool, &roles.config(&pool)).await.unwrap();

    for component in Component::ALL {
        let session = log_in(&pool, roles.user(component)).await;

        let checked = crate::schema::check(&session, &crate::MIGRATOR).await;

        assert!(checked.is_ok(), "{component}: {checked:?}");
        session.close().await;
    }
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_each_role_a_statement_outside_its_grants(pool: PgPool) {
    let roles = Roles::new();
    migrate_with(&pool, &roles.config(&pool)).await.unwrap();

    for component in Component::ALL {
        let session = log_in(&pool, roles.user(component)).await;

        let refused = sqlx::query(forbidden(component)).execute(&session).await;

        assert!(
            matches!(&refused, Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42501")),
            "{component}: {refused:?}"
        );
        session.close().await;
    }
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn lets_the_roles_apart_from_the_scheduler_reach_no_other_table(pool: PgPool) {
    let roles = Roles::new();
    migrate_with(&pool, &roles.config(&pool)).await.unwrap();

    let own = [
        (
            Component::Broker,
            &[
                "_sqlx_migrations",
                "broker_events",
                "broker_grants",
                "broker_messages",
                "broker_readings",
            ][..],
        ),
        (
            Component::Gateway,
            &[
                "_sqlx_migrations",
                "gateway_calls",
                "gateway_days",
                "gateway_leases",
                "gateway_runs",
            ],
        ),
        (
            Component::Puller,
            &[
                "_sqlx_migrations",
                "event_log",
                "forge_connections",
                "observation_passes",
                "puller_workspaces",
                "pullers",
                "repository_snapshots",
                "ticket_observations",
                "workspace_repositories",
            ],
        ),
        (
            Component::Publisher,
            &[
                "_sqlx_migrations",
                "event_log",
                "forge_connections",
                "publisher_commands",
                "run_bundles",
                "run_manifests",
                "ticket_requests",
                "workspace_repositories",
            ],
        ),
    ];
    for (component, tables) in own {
        let reached: Vec<String> = sqlx::query_scalar(
            "SELECT c.relname::text FROM pg_class AS c \
             INNER JOIN pg_namespace AS n ON c.relnamespace = n.oid \
             WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p', 'v', 'm', 'S') \
             AND (has_table_privilege($1, c.oid, 'DELETE, TRUNCATE, TRIGGER') \
             OR has_any_column_privilege($1, c.oid, 'SELECT, INSERT, UPDATE, REFERENCES')) \
             ORDER BY 1",
        )
        .bind(roles.user(component))
        .fetch_all(&pool)
        .await
        .unwrap();

        assert_eq!(reached, tables, "{component}");
    }
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn takes_back_a_privilege_granted_by_hand(pool: PgPool) {
    let roles = Roles::new();
    let config = roles.config(&pool);
    migrate_with(&pool, &config).await.unwrap();
    let broker = roles.user(Component::Broker);
    sqlx::raw_sql(AssertSqlSafe(format!("GRANT SELECT ON users TO {broker}")))
        .execute(&pool)
        .await
        .unwrap();

    migrate_with(&pool, &config).await.unwrap();

    let reads: bool = sqlx::query_scalar("SELECT has_table_privilege($1, 'users', 'SELECT')")
        .bind(broker)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!reads);
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn sets_a_role_s_password_from_its_file_as_a_scram_verifier(pool: PgPool) {
    let roles = Roles::new();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("postgres-ui");
    std::fs::write(&file, "correct horse battery staple\n").unwrap();
    let mut config = roles.config(&pool);
    config.roles.get_mut(&Component::Ui).unwrap().password_file = Some(file);

    migrate_with(&pool, &config).await.unwrap();

    let stored = stored_password(&pool, roles.user(Component::Ui)).await;
    assert!(
        stored
            .as_deref()
            .is_some_and(|v| v.starts_with("SCRAM-SHA-256$4096:")),
        "the stored password is no SCRAM-SHA-256 verifier"
    );
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn changes_the_password_of_a_role_it_created_once_its_file_changes(pool: PgPool) {
    let roles = Roles::new();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("postgres-ui");
    std::fs::write(&file, "correct horse battery staple").unwrap();
    let mut config = roles.config(&pool);
    config.roles.get_mut(&Component::Ui).unwrap().password_file = Some(file.clone());
    migrate_with(&pool, &config).await.unwrap();
    let before = stored_password(&pool, roles.user(Component::Ui)).await;
    std::fs::write(&file, "a rotated password, longer").unwrap();

    migrate_with(&pool, &config).await.unwrap();

    let after = stored_password(&pool, roles.user(Component::Ui)).await;
    assert!(before != after, "the stored password did not change");
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_role_that_can_do_more_than_its_grants(pool: PgPool) {
    let roles = Roles::new();
    let runner = roles.user(Component::Runner).to_owned();
    let member = format!("{runner}_member");
    let owner = pool.connect_options().get_username().to_owned();
    let cases = [
        (
            format!("CREATE ROLE {runner} LOGIN SUPERUSER"),
            "is a superuser",
        ),
        (
            format!("CREATE ROLE {runner} LOGIN CREATEROLE"),
            "has CREATEROLE",
        ),
        (
            format!("CREATE ROLE {runner} LOGIN CREATEDB"),
            "has CREATEDB",
        ),
        (
            format!("CREATE ROLE {runner} LOGIN REPLICATION"),
            "has REPLICATION",
        ),
        (
            format!("CREATE ROLE {runner} LOGIN BYPASSRLS"),
            "has BYPASSRLS",
        ),
        (
            format!("CREATE ROLE {runner} LOGIN IN ROLE {owner}"),
            "is a member of another role",
        ),
        (
            format!("CREATE ROLE {runner} LOGIN; CREATE ROLE {member} LOGIN IN ROLE {runner}"),
            "has a member other than the owner",
        ),
        (
            format!(
                "CREATE ROLE {runner} LOGIN; CREATE TABLE owned (); ALTER TABLE owned OWNER TO {runner}"
            ),
            "owns a database or an object of one",
        ),
        (
            format!(
                "CREATE ROLE {runner} LOGIN; DO $$ BEGIN EXECUTE format('GRANT CREATE ON DATABASE %I TO {runner}', current_database()); END $$"
            ),
            "may create schemas in the database",
        ),
        (
            format!("CREATE ROLE {runner} LOGIN; GRANT CREATE ON SCHEMA public TO {runner}"),
            "may create objects in the schema public",
        ),
    ];
    for (setup, expected) in cases {
        sqlx::raw_sql(AssertSqlSafe(setup))
            .execute(&pool)
            .await
            .unwrap();

        let migrated = migrate_with(&pool, &roles.config(&pool)).await;

        assert!(
            matches!(&migrated, Err(DatabaseError::Role(RoleError::Privileged(user, reason)))
                if *user == runner && reason == expected),
            "{expected}: {migrated:?}"
        );
        drop_role(&pool, &member).await;
        drop_role(&pool, &runner).await;
    }
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_database_where_every_role_may_create(pool: PgPool) {
    let roles = Roles::new();
    let cases = [
        (
            "DO $$ BEGIN EXECUTE format('GRANT CREATE ON DATABASE %I TO PUBLIC', current_database()); END $$",
            "schemas in the database",
            "DO $$ BEGIN EXECUTE format('REVOKE CREATE ON DATABASE %I FROM PUBLIC', current_database()); END $$",
        ),
        (
            "GRANT CREATE ON SCHEMA public TO PUBLIC",
            "objects in the schema public",
            "REVOKE CREATE ON SCHEMA public FROM PUBLIC",
        ),
    ];
    for (grant, expected, revoke) in cases {
        sqlx::raw_sql(grant).execute(&pool).await.unwrap();

        let migrated = migrate_with(&pool, &roles.config(&pool)).await;

        assert!(
            matches!(&migrated, Err(DatabaseError::Role(RoleError::PublicCreate(what, _))) if *what == expected),
            "{expected}: {migrated:?}"
        );
        sqlx::raw_sql(revoke).execute(&pool).await.unwrap();
    }
    let created: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)")
            .bind(roles.user(Component::Ui))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!created);
}

#[sqlx::test(migrations = false)]
async fn refuses_to_set_the_password_of_a_role_it_did_not_create(pool: PgPool) {
    let roles = Roles::new();
    let ui = roles.user(Component::Ui);
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE ROLE {ui} LOGIN")))
        .execute(&pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("postgres-ui-password");
    std::fs::write(&file, "a password the operator did not mean for this role").unwrap();
    let mut config = roles.config(&pool);
    config.roles.get_mut(&Component::Ui).unwrap().password_file = Some(file);

    let migrated = migrate_with(&pool, &config).await;

    assert!(
        matches!(&migrated, Err(DatabaseError::Role(RoleError::Foreign(user))) if user == ui),
        "{migrated:?}"
    );
    assert!(
        stored_password(&pool, ui).await.is_none(),
        "the role was given a password"
    );
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_role_created_for_another_database(pool: PgPool) {
    let roles = Roles::new();
    let ui = roles.user(Component::Ui);
    sqlx::raw_sql(AssertSqlSafe(format!(
        "CREATE ROLE {ui} LOGIN; COMMENT ON ROLE {ui} IS '{TAG}elsewhere'"
    )))
    .execute(&pool)
    .await
    .unwrap();

    let migrated = migrate_with(&pool, &roles.config(&pool)).await;

    assert!(
        matches!(&migrated, Err(DatabaseError::Role(RoleError::OtherDatabase(user, database)))
            if user == ui && database == "elsewhere"),
        "{migrated:?}"
    );
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn grants_a_role_the_operator_created_without_changing_it(pool: PgPool) {
    let roles = Roles::new();
    let ui = roles.user(Component::Ui);
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE ROLE {ui} LOGIN")))
        .execute(&pool)
        .await
        .unwrap();

    migrate_with(&pool, &roles.config(&pool)).await.unwrap();

    let reads: bool = sqlx::query_scalar("SELECT has_table_privilege($1, 'users', 'SELECT')")
        .bind(ui)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(reads);
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_component_on_the_owner_s_role(pool: PgPool) {
    let roles = Roles::new();
    let owner = pool.connect_options().get_username().to_owned();
    let mut config = roles.config(&pool);
    config.roles.get_mut(&Component::Gateway).unwrap().user = Some(owner.clone());

    let migrated = migrate_with(&pool, &config).await;

    assert!(
        matches!(&migrated, Err(DatabaseError::OwnerRole(Component::Gateway, user)) if *user == owner),
        "{migrated:?}"
    );
    roles.remove(&pool).await;
}

#[sqlx::test(migrations = false)]
async fn migrates_as_an_owner_that_is_no_superuser(pool: PgPool) {
    let roles = Roles::new();
    let owner = format!("{}_owner", roles.user(Component::Ui));
    let superuser = pool.connect_options().get_username().to_owned();
    sqlx::raw_sql(AssertSqlSafe(format!(
        "CREATE ROLE {owner} LOGIN CREATEROLE; \
         DO $$ BEGIN EXECUTE format('ALTER DATABASE %I OWNER TO {owner}', current_database()); END $$"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let as_owner = log_in(&pool, &owner).await;

    let migrated = migrate_with(&as_owner, &roles.config(&pool)).await;

    assert!(migrated.is_ok(), "{migrated:?}");
    as_owner.close().await;
    roles.remove(&pool).await;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "DO $$ BEGIN EXECUTE format('ALTER DATABASE %I OWNER TO {superuser}', current_database()); END $$"
    )))
    .execute(&pool)
    .await
    .unwrap();
    drop_role(&pool, &owner).await;
}

#[sqlx::test(migrations = false)]
async fn connects_each_component_as_its_role(pool: PgPool) {
    let roles = Roles::new();
    let config = roles.config(&pool);
    migrate_with(&pool, &config).await.unwrap();

    for component in Component::ALL {
        let database = crate::Database::connect(&config, component).await.unwrap();

        let user: String = sqlx::query_scalar("SELECT current_user::text")
            .fetch_one(database.pool())
            .await
            .unwrap();
        assert_eq!(user, roles.user(component), "{component}");
        database.pool().close().await;
    }
    roles.remove(&pool).await;
}

#[sqlx::test]
async fn grants_every_table_of_the_schema_to_a_component(pool: PgPool) {
    let granted = Component::ALL
        .into_iter()
        .flat_map(grants)
        .map(|grant| grant.table)
        .collect::<std::collections::BTreeSet<_>>();

    let tables: Vec<String> =
        sqlx::query_scalar("SELECT tablename::text FROM pg_tables WHERE schemaname = 'public'")
            .fetch_all(&pool)
            .await
            .unwrap();

    let ungranted = tables
        .iter()
        .filter(|table| !granted.contains(table.as_str()))
        .collect::<Vec<_>>();
    assert!(
        ungranted.is_empty(),
        "no component reaches {ungranted:?}: grant them in roles.rs"
    );
}
