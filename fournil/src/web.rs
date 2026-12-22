//! Serves the web UI, alone as `fournil ui` or inside `fournil standalone`.

use std::error::Error;
use std::future::Future;
use std::path::Path;

use artifact_store_local::LocalArtifactStore;
use domain::config::OperatorConfig;
use store_postgres::accounts::Accounts;

use crate::forges::Forges;
use crate::{config, standalone};

/// Serves the UI from what `fournil standalone` keeps in the state directory and the accounts
/// of the database, until `shutdown`.
pub async fn serve_alone(
    config_file: &Path,
    args: ui::Args,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), Box<dyn Error>> {
    let config = config::load(config_file)?;
    let database =
        store_postgres::Database::connect(&config.database, domain::config::Component::Ui).await?;
    let forges = Forges::from_config(&config)?;
    let artifacts_dir = config.state_dir.join("artifacts");
    let artifacts = LocalArtifactStore::new(&artifacts_dir).map_err(|error| {
        format!(
            "cannot open the artifact store {}: {error}",
            artifacts_dir.display()
        )
    })?;
    serve(
        config,
        forges,
        artifacts,
        database.accounts(),
        args,
        shutdown,
    )
    .await?;
    Ok(())
}

/// Serves the UI on what its caller already opened, until `shutdown`.
///
/// # Errors
///
/// What `ui::serve` refuses or fails on.
pub async fn serve(
    config: OperatorConfig,
    forges: Forges,
    artifacts: LocalArtifactStore,
    accounts: Accounts,
    args: ui::Args,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ui::ServeError> {
    let catalogue = PiCatalogue {
        program: config.runner.local.pi.program.clone(),
        env: standalone::pricing_env(&config),
    };
    ui::serve(
        args, config, forges, &catalogue, artifacts, accounts, shutdown,
    )
    .await
}

/// pi's catalogue of Anthropic models, which the model provider pages offer.
struct PiCatalogue {
    program: std::path::PathBuf,
    env: Vec<(String, String)>,
}

impl ui::ModelCatalogue for PiCatalogue {
    fn anthropic_models(&self) -> Result<Vec<ui::CatalogueModel>, String> {
        let price = |usd: f64| (usd > 0.0).then_some(usd);
        engine_pi::provider_models(&self.program, &self.env, "anthropic")
            .map(|models| {
                models
                    .into_iter()
                    .map(|model| ui::CatalogueModel {
                        id: model.id,
                        input_usd_per_mtok: price(model.input_usd_per_mtok),
                        output_usd_per_mtok: price(model.output_usd_per_mtok),
                    })
                    .collect()
            })
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use domain::config::Component;
    use store_postgres::testing::as_component;

    use super::*;
    use crate::{Cli, Command, testing};

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn serves_the_ui_on_the_loopback_until_shutdown(pool: sqlx::PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let password_file = dir.path().join("admin.password");
        std::fs::write(&password_file, "correct horse battery staple").unwrap();
        let mut config = testing::parse(&testing::minimal_config(
            dir.path(),
            "postgres://fournil@localhost/fournil",
        ));
        config.auth.super_admin = Some(domain::config::SuperAdmin {
            email: "root@acme.example".into(),
            password_file,
        });
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = free.local_addr().unwrap();
        drop(free);
        let cli = Cli::try_parse_from(["fournil", "ui", "--listen", &address.to_string()]).unwrap();
        let Command::Ui(args) = cli.command else {
            panic!("not the ui subcommand: {:?}", cli.command);
        };
        let forges = Forges::from_config(&config).unwrap();
        let artifacts = LocalArtifactStore::new(dir.path().join("artifacts")).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();

        let ask = async {
            let url = format!("http://{address}/api/v1/session");
            let mut answer = None;
            for _ in 0..100 {
                if let Ok(response) = reqwest::get(&url).await {
                    answer = Some(response.status());
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            stop.send(()).unwrap();
            answer
        };
        let (served, answer) = tokio::join!(
            serve(
                config,
                forges,
                artifacts,
                Accounts::new(as_component(&pool, Component::Ui).await),
                args,
                async {
                    stopped.await.ok();
                }
            ),
            ask
        );

        assert!(served.is_ok(), "{served:?}");
        assert_eq!(answer, Some(reqwest::StatusCode::OK));
    }

    #[sqlx::test(migrations = false)]
    async fn refuses_to_serve_the_ui_on_a_database_fournil_migrate_has_not_brought_up_to_date(
        pool: sqlx::PgPool,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut database = testing::database_of(&pool);
        database
            .roles
            .retain(|component, _| *component == Component::Ui);
        let file = testing::config_file(dir.path(), &database);
        let cli = Cli::try_parse_from(["fournil", "ui"]).unwrap();
        let Command::Ui(args) = cli.command else {
            panic!("not the ui subcommand: {:?}", cli.command);
        };

        let served = serve_alone(&file, args, std::future::ready(())).await;

        let error = served.unwrap_err();
        assert!(
            matches!(
                error.downcast_ref(),
                Some(store_postgres::DatabaseError::Schema {
                    source: store_postgres::SchemaError::Behind(_),
                    ..
                })
            ),
            "{error:?}"
        );
    }
}
