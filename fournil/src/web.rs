//! Serves the web UI, alone as `fournil ui` or inside `fournil standalone`.

use std::error::Error;
use std::future::Future;
use std::path::Path;

use domain::config::OperatorConfig;
use store_postgres::accounts::Accounts;

use crate::{config, scheduling};

/// Serves the UI from what the puller keeps in the database, until `shutdown`.
pub async fn serve_alone(
    config_file: &Path,
    args: ui::Args,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), Box<dyn Error>> {
    let config = config::load(config_file)?;
    let database =
        store_postgres::Database::connect(&config.database, domain::config::Component::Ui).await?;
    serve(config, database.accounts(), args, shutdown).await?;
    Ok(())
}

/// Serves the UI on what its caller already opened, until `shutdown`.
///
/// # Errors
///
/// What `ui::serve` refuses or fails on.
pub async fn serve(
    config: OperatorConfig,
    accounts: Accounts,
    args: ui::Args,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ui::ServeError> {
    let catalogue = PiCatalogue {
        program: config.runner.local.pi.program.clone(),
        env: scheduling::pricing_env(&config),
    };
    ui::serve(args, config, &catalogue, accounts, shutdown).await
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

    const PUBLIC_URL: &str = "https://fournil.acme.example";

    /// A replica of `fournil ui` at `address`, on a configuration that names the private key of
    /// the credentials in a file it does not have.
    async fn replica(
        accounts: Accounts,
        dir: &Path,
        address: std::net::SocketAddr,
        stop: tokio_util::sync::CancellationToken,
    ) -> Result<(), ui::ServeError> {
        let mut config = testing::parse(&testing::minimal_config(
            dir,
            "postgres://fournil@localhost/fournil",
        ));
        config.model_providers.private_key_file = Some(dir.join("not-mounted.pem"));
        config.auth.super_admin = Some(domain::config::SuperAdmin {
            email: "root@acme.example".into(),
            password_file: dir.join("admin.password"),
        });
        let session_key = dir.join("session.key");
        let cli = Cli::try_parse_from([
            "fournil",
            "ui",
            "--listen",
            &address.to_string(),
            "--public-url",
            PUBLIC_URL,
            "--session-key-file",
            session_key.to_str().unwrap(),
        ])
        .unwrap();
        let Command::Ui(args) = cli.command else {
            panic!("not the ui subcommand: {:?}", cli.command);
        };
        serve(config, accounts, args, stop.cancelled_owned()).await
    }

    async fn listens(address: std::net::SocketAddr) {
        for _ in 0..200 {
            if tokio::net::TcpStream::connect(address).await.is_ok() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("nothing listens on {address}");
    }

    async fn log_in(address: std::net::SocketAddr, password: &str) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!("http://{address}/api/v1/session"))
            .header("origin", PUBLIC_URL)
            .json(&serde_json::json!({"email": "root@acme.example", "password": password}))
            .send()
            .await
            .unwrap()
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn two_replicas_started_at_once_share_the_sessions_and_the_login_limit(
        pool: sqlx::PgPool,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let password = uuid::Uuid::now_v7().to_string();
        std::fs::write(dir.path().join("admin.password"), &password).unwrap();
        std::fs::write(dir.path().join("session.key"), [7; 32]).unwrap();
        let accounts = (
            Accounts::new(as_component(&pool, Component::Ui).await),
            Accounts::new(as_component(&pool, Component::Ui).await),
        );
        let free = [(); 2].map(|()| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
        let [one, other] = free.map(|listener| listener.local_addr().unwrap());
        let stop = tokio_util::sync::CancellationToken::new();

        let ask = async {
            let _stops_both = stop.clone().drop_guard();
            tokio::join!(listens(one), listens(other));
            let signed_in = log_in(one, &password).await;
            let cookie = signed_in.headers()["set-cookie"].to_str().unwrap();
            let read = reqwest::Client::new()
                .get(format!("http://{other}/api/v1/workspaces"))
                .header("cookie", cookie.split(';').next().unwrap())
                .send()
                .await
                .unwrap()
                .status();
            let mut logins = Vec::new();
            let wrong = uuid::Uuid::now_v7().to_string();
            for address in [one, other, one, other, one, other] {
                logins.push(log_in(address, &wrong).await.status().as_u16());
            }
            (read, logins)
        };
        let (first, second, (read, logins)) = tokio::join!(
            replica(accounts.0, dir.path(), one, stop.clone()),
            replica(accounts.1, dir.path(), other, stop.clone()),
            ask
        );

        assert!(first.is_ok() && second.is_ok(), "{first:?} {second:?}");
        assert_eq!(read, reqwest::StatusCode::OK);
        assert_eq!(logins, [401, 401, 401, 401, 401, 429]);
    }
}
