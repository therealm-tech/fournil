//! `fournil controller`: the puller, the scheduler and the publisher in one process, which talk
//! through PostgreSQL as they would apart.

use domain::config::{Component, OperatorConfig};
use store_postgres::credentials::KeyError;
use store_postgres::{Database, DatabaseError};
use tokio_util::sync::CancellationToken;

use crate::forges::{Forges, keyring};
use crate::publishing::{self, PublishingError};
use crate::pulling::{self, PullingError};
use crate::run_keys::RunnersApart;
use crate::scheduling::{Scheduling, SchedulingError, Turn};
use crate::ticking::stopping_the_others;

#[derive(Debug, thiserror::Error)]
pub enum ControllerError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    CredentialKey(#[from] KeyError),
    #[error(transparent)]
    Publishing(#[from] PublishingError),
    #[error(transparent)]
    Pulling(#[from] PullingError),
    #[error(transparent)]
    Scheduling(#[from] SchedulingError),
}

/// Runs the three roles until `shutdown`, or until one of them fails, which stops the others. The
/// scheduler waits for its turn while the two others work.
///
/// # Errors
///
/// Those of each role.
pub async fn controller(
    config: &OperatorConfig,
    shutdown: CancellationToken,
) -> Result<(), ControllerError> {
    let keyring = keyring(&config.model_providers)?;
    let scheduling = Scheduling::read(config, keyring.clone())?;
    let runners = RunnersApart::read(config).map_err(SchedulingError::RunKey)?;
    let database = Database::connect(&config.database, Component::Scheduler).await?;
    // On a pool of its own, which each command holds a connection of while it is done.
    let publisher_database = Database::connect(&config.database, Component::Scheduler).await?;
    let refusals = scheduling.refusals();
    // Each role's own: the routes of one never change under another's work.
    let forges = |database: &Database| {
        Forges::new(
            database.clone(),
            keyring.clone(),
            config.allowed_hosts.clone(),
            refusals.clone(),
        )
    };
    let publishing = publishing::serve(
        &publisher_database,
        forges(&publisher_database),
        &config.state_dir,
        &shutdown,
    );
    let pulled = forges(&database);
    let pulling = pulling::serve(&database, pulled.clone(), pulled, config, &shutdown);
    let turn = Turn::now(&database).await.map_err(SchedulingError::Lock)?;
    let (published, pulled, scheduled) = Box::pin(async {
        tokio::join!(
            stopping_the_others(&shutdown, publishing),
            stopping_the_others(&shutdown, pulling),
            stopping_the_others(
                &shutdown,
                scheduling.lead(config, &database, turn, runners, &shutdown)
            ),
        )
    })
    .await;
    published?;
    pulled?;
    Ok(scheduled?)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sqlx::PgPool;

    use super::*;
    use crate::testing;

    fn config(pool: &PgPool, state_dir: &std::path::Path) -> OperatorConfig {
        let mut config = testing::parse(&testing::minimal_config(state_dir, "unused"));
        config.database = testing::database_of(pool);
        config
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn pulls_and_publishes_while_its_scheduler_waits_for_its_turn(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let config = config(&pool, dir.path());
        let _other = testing::locked(&pool).await;
        let shutdown = CancellationToken::new();
        let look = async {
            let pulled = tokio::time::timeout(Duration::from_secs(20), async {
                let alive = "SELECT count(*) FROM pullers";
                while sqlx::query_scalar::<_, i64>(alive)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
                    == 0
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
            let pulled = pulled.await.is_ok();
            shutdown.cancel();
            pulled
        };

        let (stopped, pulled) = tokio::join!(controller(&config, shutdown.clone()), look);

        assert!(stopped.is_ok(), "{stopped:?}");
        assert!(pulled, "no puller started");
        assert!(dir.path().join("publisher").exists());
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn stops_when_one_of_its_roles_fails(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let config = config(&pool, dir.path());
        std::fs::write(dir.path().join("publisher"), "not a directory").unwrap();

        let stopped = Box::pin(controller(&config, CancellationToken::new())).await;

        assert!(
            matches!(stopped, Err(ControllerError::Publishing(_))),
            "{stopped:?}"
        );
    }
}
