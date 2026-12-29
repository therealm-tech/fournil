#[cfg(test)]
mod command_line_reference;
mod config;
mod connections;
mod controller;
mod events;
mod feed;
mod forges;
mod key_pair;
mod listing;
mod messages;
mod notifications;
mod notifier;
mod opening;
mod ports;
mod publishing;
mod pulling;
mod purge;
mod resealing;
mod run_keys;
mod runner;
mod running;
mod scheduling;
mod standalone;
#[cfg(test)]
mod testing;
mod ticking;
mod web;
mod workspaces;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use domain::config::Component;
use store_postgres::Database;
use store_postgres::event_log::PgEventLog;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum LogFormat {
    Text,
    Json,
}

#[derive(Debug, Parser)]
#[command(about, version)]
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
    /// Run every component in this one process, the web UI included, until stopped
    Standalone(ui::Args),
    /// Run the puller, the scheduler and the publisher in this one process, until stopped
    Controller,
    /// Read the forges, and keep what they say of the tickets in the database: one or several,
    /// which share the workspaces
    Puller,
    /// Decide each ticket's next step, one instance at a time: the others wait for their turn
    Scheduler,
    /// Do what the scheduler asks of the forges: push branches, open pull requests, post reviews
    /// and turn auto-merge on or off
    Publisher,
    /// Start the runs the scheduler asks for, in Kubernetes pods or in containers: one or several,
    /// which share the runs
    Runner,
    /// Print what agents shared through the broker, and who read it, from the event log
    Messages(messages::Args),
    /// Export the event log to standard output, one CloudEvents document per line
    Events,
    /// Serve the web UI and its API
    Ui(ui::Args),
    /// Serve the model gateway the run pods reach their model through: one replica, or several on
    /// the same database
    Gateway(gateway::Args),
    /// Serve the broker the runs share facts through: one replica, or several on the same database
    Broker(broker::Args),
    /// Serve MCP on standard input and output to a person's own agent, which opens tickets through
    /// the API of a Fournil that runs elsewhere; it reads no configuration file
    Mcp(mcp::Args),
    /// Write a new key pair, for the model providers' credentials, the model gateway or the runners
    KeyPair(key_pair::Args),
    /// Apply the database migrations as the owner, then give each component its role and
    /// grant it its tables, and exit
    Migrate,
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
        Command::Standalone(args) => {
            let config = config::load(&cli.config_file)?;
            standalone::standalone(config, args, ticking::stop_on_signal()).await?;
        }
        Command::Controller => {
            let config = config::load(&cli.config_file)?;
            Box::pin(controller::controller(&config, ticking::stop_on_signal())).await?;
        }
        Command::Puller => {
            let config = config::load(&cli.config_file)?;
            pulling::puller(&config, ticking::stop_on_signal()).await?;
        }
        Command::Scheduler => {
            let config = config::load(&cli.config_file)?;
            Box::pin(scheduling::scheduler(&config, ticking::stop_on_signal())).await?;
        }
        Command::Publisher => {
            let config = config::load(&cli.config_file)?;
            publishing::publisher(&config, ticking::stop_on_signal()).await?;
        }
        Command::Runner => {
            let config = config::load(&cli.config_file)?;
            Box::pin(runner::runner(&config, ticking::stop_on_signal())).await?;
        }
        Command::Messages(args) => {
            let text = messages::run(&event_log(&cli.config_file).await?, &args).await?;
            print!("{text}");
        }
        Command::Events => {
            let log = event_log(&cli.config_file).await?;
            events::export(&log, &mut std::io::stdout().lock()).await?;
        }
        Command::Ui(args) => {
            let shutdown = ticking::stop_on_signal().cancelled_owned();
            web::serve_alone(&cli.config_file, args, shutdown).await?;
        }
        Command::Gateway(args) => {
            let config = config::load(&cli.config_file)?;
            let component = domain::config::Component::Gateway;
            let database = store_postgres::Database::connect(&config.database, component).await?;
            let shutdown = ticking::stop_on_signal().cancelled_owned();
            gateway::serve(args, &database, shutdown).await?;
        }
        Command::Broker(args) => {
            let config = config::load(&cli.config_file)?;
            let database = Database::connect(&config.database, Component::Broker).await?;
            let base = config.runner.broker().map(|endpoint| endpoint.url.as_str());
            broker::serve(&args, base, &database, ticking::stop_on_signal()).await?;
        }
        Command::Mcp(args) => mcp::serve(&args).await?,
        Command::KeyPair(args) => key_pair::run(&args)?,
        Command::Migrate => {
            store_postgres::migrate(&config::load(&cli.config_file)?.database).await?;
        }
    }
    Ok(())
}

/// The event log, as the UI's role reads it: no component that only reads it has less.
async fn event_log(config_file: &Path) -> Result<PgEventLog, Box<dyn Error>> {
    let config = config::load(config_file)?;
    let database = Database::connect(&config.database, Component::Ui).await?;
    Ok(database.event_log())
}

/// Reports why fournil stops, with every cause in the chain.
fn fail(error: &dyn Error) -> ExitCode {
    tracing::error!(error = ticking::chain(error), "cannot go on");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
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
            "--repository",
            "acme/shop",
            "--format",
            "json",
        ];

        let cli = Cli::try_parse_from(args).unwrap();

        assert!(matches!(cli.command, Command::Messages(_)));
    }

    #[test]
    fn prints_the_version_of_the_release() {
        let error = Cli::try_parse_from(["fournil", "--version"]).unwrap_err();

        assert_eq!(error.kind(), clap::error::ErrorKind::DisplayVersion);
        assert_eq!(
            error.to_string(),
            format!("fournil {}\n", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn parses_the_events_subcommand() {
        let cli = Cli::try_parse_from(["fournil", "events"]).unwrap();

        assert!(matches!(cli.command, Command::Events));
    }

    #[test]
    fn parses_the_global_logging_options_after_the_subcommand() {
        let args = ["fournil", "migrate", "--log-format", "json"];

        let cli = Cli::try_parse_from(args).unwrap();

        assert!(matches!(cli.log_format, LogFormat::Json));
    }

    #[test]
    fn parses_the_standalone_subcommand_with_the_listen_address_of_its_ui() {
        let args = ["fournil", "standalone", "--listen", "0.0.0.0:9000"];

        let cli = Cli::try_parse_from(args).unwrap();

        let Command::Standalone(ui) = cli.command else {
            panic!("not the standalone subcommand: {:?}", cli.command);
        };
        assert_eq!(ui.listen.port(), 9000);
    }

    #[test]
    fn parses_the_publisher_subcommand() {
        let cli = Cli::try_parse_from(["fournil", "publisher"]).unwrap();

        assert!(matches!(cli.command, Command::Publisher));
    }

    #[test]
    fn parses_the_broker_subcommand_with_its_listen_address() {
        let args = ["fournil", "broker", "--listen", "127.0.0.1:7171"];

        let cli = Cli::try_parse_from(args).unwrap();

        let Command::Broker(broker) = cli.command else {
            panic!("not the broker subcommand: {:?}", cli.command);
        };
        assert_eq!(broker.listen.port(), 7171);
    }

    #[test]
    fn parses_the_runner_subcommand() {
        let cli = Cli::try_parse_from(["fournil", "runner"]).unwrap();

        assert!(matches!(cli.command, Command::Runner));
    }

    #[test]
    fn has_no_run_subcommand() {
        let parsed = Cli::try_parse_from(["fournil", "run"]);

        assert!(parsed.is_err());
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
    fn parses_the_key_pair_subcommand_with_its_two_files() {
        let args = [
            "fournil",
            "key-pair",
            "--private-key-file",
            "/run/secrets/credentials.pem",
            "--public-key-file",
            "/run/secrets/credentials.pub",
        ];

        let cli = Cli::try_parse_from(args).unwrap();

        let Command::KeyPair(key_pair) = cli.command else {
            panic!("not the key-pair subcommand: {:?}", cli.command);
        };
        assert_eq!(
            key_pair.private_key_file,
            PathBuf::from("/run/secrets/credentials.pem")
        );
    }

    #[test]
    fn parses_the_mcp_subcommand_with_the_address_and_the_token_file() {
        let args = [
            "fournil",
            "mcp",
            "--url",
            "https://fournil.acme.example",
            "--token-file",
            "/home/ada/.config/fournil/token",
        ];

        let cli = Cli::try_parse_from(args).unwrap();

        let Command::Mcp(mcp) = cli.command else {
            panic!("not the mcp subcommand: {:?}", cli.command);
        };
        assert_eq!(mcp.url, "https://fournil.acme.example");
    }

    #[test]
    fn parses_the_ui_subcommand_on_its_default_loopback_address() {
        let cli = Cli::try_parse_from(["fournil", "ui"]).unwrap();

        let Command::Ui(ui) = cli.command else {
            panic!("not the ui subcommand: {:?}", cli.command);
        };
        assert!(ui.listen.ip().is_loopback());
    }

    #[test]
    fn parses_the_migrate_subcommand() {
        let cli = Cli::try_parse_from(["fournil", "migrate"]).unwrap();

        assert!(matches!(cli.command, Command::Migrate));
    }

    #[sqlx::test(migrations = false)]
    async fn migrates_the_database_of_the_configuration(pool: sqlx::PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let roles = store_postgres::testing::Roles::new();
        let file = testing::config_file(dir.path(), &roles.config(&pool));
        let file = file.to_str().unwrap();
        let cli = Cli::try_parse_from(["fournil", "migrate", "--config-file", file]).unwrap();

        let migrated = execute(cli).await;

        assert!(migrated.is_ok(), "{migrated:?}");
        let checked = store_postgres::schema::check(&pool, &store_postgres::MIGRATOR).await;
        assert!(checked.is_ok(), "{checked:?}");
        roles.remove(&pool).await;
    }
}
