//! Whether the database holds the schema this build expects, which every component checks
//! before it starts: only `fournil migrate` changes it.

use std::collections::BTreeMap;

use sqlx::PgPool;
use sqlx::migrate::Migrator;

#[derive(Debug, thiserror::Error)]
pub enum SchemaError {
    #[error("the database lacks migration {0} of this build: run `fournil migrate`")]
    Behind(i64),
    #[error(
        "the database holds migration {0}, which this build does not know: a newer fournil \
         migrated it, so run that version"
    )]
    Ahead(i64),
    #[error(
        "migration {0} failed when `fournil migrate` applied it: fix what its error said, then \
         run `fournil migrate` again"
    )]
    Failed(i64),
    #[error(
        "migration {0} in the database differs from this build's: the two are not the same \
         release"
    )]
    Changed(i64),
    #[error("this role cannot read the schema's version: run `fournil migrate`, which grants it")]
    Unreadable(#[source] sqlx::Error),
    #[error("cannot read the schema's version")]
    Database(#[source] sqlx::Error),
}

/// Checks that `pool`'s database holds every migration of `migrator`, unchanged, and no other.
///
/// # Errors
///
/// The first migration that differs, or why the database could not be read.
pub async fn check(pool: &PgPool, migrator: &Migrator) -> Result<(), SchemaError> {
    let rows: Vec<(i64, bool, Vec<u8>)> =
        match sqlx::query_as(include_str!("../queries/schema/applied.sql"))
            .fetch_all(pool)
            .await
        {
            Ok(rows) => rows,
            Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("42P01") => {
                Vec::new()
            }
            Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("42501") => {
                return Err(SchemaError::Unreadable(sqlx::Error::Database(error)));
            }
            Err(error) => return Err(SchemaError::Database(error)),
        };
    let mut applied = rows
        .into_iter()
        .map(|(version, success, checksum)| (version, (success, checksum)))
        .collect::<BTreeMap<_, _>>();
    if let Some((&version, _)) = applied.iter().find(|(_, (success, _))| !success) {
        return Err(SchemaError::Failed(version));
    }
    for migration in migrator
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
    {
        match applied.remove(&migration.version) {
            None => return Err(SchemaError::Behind(migration.version)),
            Some((_, checksum)) if checksum != *migration.checksum => {
                return Err(SchemaError::Changed(migration.version));
            }
            Some(_) => {}
        }
    }
    match applied.into_keys().next() {
        Some(version) => Err(SchemaError::Ahead(version)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MIGRATOR;

    #[sqlx::test]
    async fn accepts_a_database_this_build_migrated(pool: PgPool) {
        let checked = check(&pool, &MIGRATOR).await;

        assert!(checked.is_ok(), "{checked:?}");
    }

    #[sqlx::test(migrations = false)]
    async fn names_the_first_migration_an_empty_database_lacks(pool: PgPool) {
        let first = MIGRATOR.iter().next().unwrap().version;

        let checked = check(&pool, &MIGRATOR).await;

        assert!(
            matches!(&checked, Err(SchemaError::Behind(v)) if *v == first),
            "{checked:?}"
        );
        assert!(
            checked
                .unwrap_err()
                .to_string()
                .contains("run `fournil migrate`")
        );
    }

    #[sqlx::test]
    async fn names_the_last_migration_a_database_one_release_behind_lacks(pool: PgPool) {
        let last = MIGRATOR.iter().last().unwrap().version;
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1")
            .bind(last)
            .execute(&pool)
            .await
            .unwrap();

        let checked = check(&pool, &MIGRATOR).await;

        assert!(
            matches!(checked, Err(SchemaError::Behind(v)) if v == last),
            "{checked:?}"
        );
    }

    #[sqlx::test]
    async fn refuses_a_database_a_newer_build_migrated(pool: PgPool) {
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, \
             execution_time) VALUES (99991231000000, 'newer', TRUE, '\\x00', 0)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let checked = check(&pool, &MIGRATOR).await;

        assert!(
            matches!(checked, Err(SchemaError::Ahead(99_991_231_000_000))),
            "{checked:?}"
        );
    }

    #[sqlx::test]
    async fn refuses_a_database_whose_migration_failed(pool: PgPool) {
        let last = MIGRATOR.iter().last().unwrap().version;
        sqlx::query("UPDATE _sqlx_migrations SET success = FALSE WHERE version = $1")
            .bind(last)
            .execute(&pool)
            .await
            .unwrap();

        let checked = check(&pool, &MIGRATOR).await;

        assert!(
            matches!(checked, Err(SchemaError::Failed(v)) if v == last),
            "{checked:?}"
        );
    }

    #[sqlx::test]
    async fn refuses_a_migration_that_differs_from_this_build_s(pool: PgPool) {
        let first = MIGRATOR.iter().next().unwrap().version;
        sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\x00' WHERE version = $1")
            .bind(first)
            .execute(&pool)
            .await
            .unwrap();

        let checked = check(&pool, &MIGRATOR).await;

        assert!(
            matches!(checked, Err(SchemaError::Changed(v)) if v == first),
            "{checked:?}"
        );
    }
}
