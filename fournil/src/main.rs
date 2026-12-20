#[cfg(test)]
mod command_line_reference;
mod config;
mod events;
mod forges;
mod mcp;
mod messages;
mod ports;
mod purge;
mod run;
#[cfg(test)]
mod testing;
mod workspaces;

use std::error::Error;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use artifact_store_local::LocalArtifactStore;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum LogFormat {
    Text,
    Json,
}

#[derive(Debug, Parser)]
#[command(about)]
struct Cli {
    /// `tracing` filter directive (e.g. `info`, `fournil=debug,scheduler=trace`)
    ///
    /// Syntax: <https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html#directives>
    #[arg(
        long,
        env = "FOURNIL_LOG_FILTER",
        default_value = "info",
        global = true
    )]
    log_filter: String,

    #[arg(long, env = "FOURNIL_LOG_FORMAT", value_enum, default_value_t = LogFormat::Text, global = true)]
    log_format: LogFormat,

    /// The operator's configuration, in TOML
    #[arg(
        long,
        env = "FOURNIL_CONFIG_FILE",
        default_value_os_t = PathBuf::from("fournil.toml"),
        global = true
    )]
    config_file: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Reconcile the forge with the tickets, on every tick, until stopped
    Run,
    /// Serve ticket creation to your own agent over MCP, on stdio
    Mcp,
    /// Print what agents shared through the broker, and who read it, from the event log
    Messages(messages::Args),
    /// Serve the read-only web UI and its API
    Ui(ui::Args),
    /// Serve the model gateway the run pods reach their model through, which `fournil run`
    /// drives
    Gateway(gateway::Args),
}

fn init_tracing(cli: &Cli) -> Result<(), tracing_subscriber::filter::ParseError> {
    // `EnvFilter::new` silently drops a directive it cannot parse.
    let filter = tracing_subscriber::EnvFilter::try_new(&cli.log_filter)?;
    let fmt = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr);
    match cli.log_format {
        LogFormat::Text => fmt.init(),
        LogFormat::Json => fmt.json().init(),
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(error) = init_tracing(&cli) {
        eprintln!("invalid --log-filter: {error}");
        return ExitCode::FAILURE;
    }
    match execute(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(error.as_ref()),
    }
}

/// Each subcommand fails with errors of its own types, reported alike.
async fn execute(cli: Cli) -> Result<(), Box<dyn Error>> {
    match cli.command {
        Command::Run => {
            let config = config::load(&cli.config_file)?;
            run::run(config, run::stop_on_signal()).await?;
        }
        Command::Mcp => mcp::serve(&config::load(&cli.config_file)?).await?,
        Command::Messages(args) => {
            let text = messages::run(&args)
                .map_err(|error| format!("cannot read the event log: {error}"))?;
            print!("{text}");
        }
        Command::Ui(args) => {
            let shutdown = run::stop_on_signal().cancelled_owned();
            serve_ui(&cli.config_file, args, shutdown).await?;
        }
        Command::Gateway(args) => {
            gateway::serve(args, run::stop_on_signal().cancelled_owned()).await?;
        }
    }
    Ok(())
}

/// Serves the UI from what `fournil run` keeps in the state directory and the accounts of the
/// database, until `shutdown`.
async fn serve_ui(
    config_file: &Path,
    args: ui::Args,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), Box<dyn Error>> {
    let config = config::load(config_file)?;
    let database = store_postgres::Database::connect(&config.database).await?;
    serve_ui_with(config, database.accounts(), args, shutdown).await
}

async fn serve_ui_with(
    config: domain::config::OperatorConfig,
    accounts: store_postgres::accounts::Accounts,
    args: ui::Args,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), Box<dyn Error>> {
    let forges = forges::Forges::from_config(&config)?;
    let artifacts_dir = config.state_dir.join("artifacts");
    let artifacts = LocalArtifactStore::new(&artifacts_dir).map_err(|error| {
        format!(
            "cannot open the artifact store {}: {error}",
            artifacts_dir.display()
        )
    })?;
    let catalogue = PiCatalogue {
        program: config.runner.local.pi.program.clone(),
        env: run::pricing_env(&config),
    };
    ui::serve(
        args, config, forges, &catalogue, artifacts, accounts, shutdown,
    )
    .await?;
    Ok(())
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

/// Reports why fournil stops, with every cause in the chain.
fn fail(error: &dyn Error) -> ExitCode {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    tracing::error!(error = message, "cannot go on");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use store_postgres::accounts::Accounts;

    use super::*;

    #[test]
    fn declares_valid_arguments() {
        let command = <Cli as clap::CommandFactory>::command();

        command.debug_assert();
    }

    #[test]
    fn parses_the_messages_subcommand_with_its_filters() {
        let args = [
            "fournil",
            "messages",
            "--state-dir",
            "/var/lib/fournil",
            "--repository",
            "acme/shop",
            "--format",
            "json",
        ];

        let cli = Cli::try_parse_from(args).unwrap();

        assert!(matches!(cli.command, Command::Messages(_)));
    }

    #[test]
    fn parses_the_mcp_subcommand_with_global_logging_options() {
        let args = ["fournil", "mcp", "--log-format", "json"];

        let cli = Cli::try_parse_from(args).unwrap();

        assert!(matches!(cli.command, Command::Mcp));
        assert!(matches!(cli.log_format, LogFormat::Json));
    }

    #[test]
    fn parses_the_ui_subcommand_with_its_own_options() {
        let args = [
            "fournil",
            "ui",
            "--listen",
            "0.0.0.0:9000",
            "--public-url",
            "https://fournil.acme.example",
        ];

        let cli = Cli::try_parse_from(args).unwrap();

        let Command::Ui(ui) = cli.command else {
            panic!("not the ui subcommand: {:?}", cli.command);
        };
        assert_eq!(ui.listen.port(), 9000);
        assert_eq!(
            ui.public_url.as_deref(),
            Some("https://fournil.acme.example")
        );
    }

    #[test]
    fn parses_the_ui_subcommand_on_its_default_loopback_address() {
        let cli = Cli::try_parse_from(["fournil", "ui"]).unwrap();

        let Command::Ui(ui) = cli.command else {
            panic!("not the ui subcommand: {:?}", cli.command);
        };
        assert!(ui.listen.ip().is_loopback());
    }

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
            serve_ui_with(config, Accounts::new(pool), args, async {
                stopped.await.ok();
            }),
            ask
        );

        assert!(served.is_ok(), "{served:?}");
        assert_eq!(answer, Some(reqwest::StatusCode::OK));
    }
}
