use std::process::ExitCode;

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

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Reconcile the forge with the tickets, on every tick, until stopped
    Run,
    /// Serve ticket creation to your own agent over MCP, on stdio
    Mcp,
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

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(error) = init_tracing(&cli) {
        eprintln!("invalid --log-filter: {error}");
        return ExitCode::FAILURE;
    }
    let name = match cli.command {
        Command::Run => "run",
        Command::Mcp => "mcp",
    };
    tracing::debug!(command = name, "starting");
    eprintln!("fournil {name} is not implemented");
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
    fn parses_the_mcp_subcommand_with_global_logging_options() {
        let args = ["fournil", "mcp", "--log-format", "json"];

        let cli = Cli::try_parse_from(args).unwrap();

        assert!(matches!(cli.command, Command::Mcp));
        assert!(matches!(cli.log_format, LogFormat::Json));
    }
}
