use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};

/// Runs an agent's commands in the tools container of its run
///
/// With `-c`, as a shell takes it: forwards the command to the server and prints what it prints.
#[derive(Parser)]
#[command(name = "fournil-tools", arg_required_else_help = true)]
struct Cli {
    /// The command to forward, run by the server's `bash -c`
    #[arg(short = 'c', allow_hyphen_values = true, exclusive = true)]
    command: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// The first process of the tools container: keeps the server up, and reaps what it leaves
    Init {
        #[command(flatten)]
        socket: Socket,
        /// How long the container may live, in seconds
        #[arg(long, env = "FOURNIL_TOOLS_DEADLINE")]
        deadline: u64,
    },
    /// Runs the commands the clients forward
    Serve {
        #[command(flatten)]
        socket: Socket,
    },
}

#[derive(clap::Args)]
struct Socket {
    /// The Unix socket the commands come through
    #[arg(long, env = "FOURNIL_TOOLS_SOCKET")]
    socket: PathBuf,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let ended = match (cli.command, cli.action) {
        (Some(command), _) => {
            // An engine gives its shell `-c` alone: the socket can only come from the environment.
            let Some(socket) = std::env::var_os("FOURNIL_TOOLS_SOCKET") else {
                eprintln!("FOURNIL_TOOLS_SOCKET is not set");
                return ExitCode::from(tools_exec::UNAVAILABLE);
            };
            return ExitCode::from(tools_exec::run(&PathBuf::from(socket), &command));
        }
        (None, Some(Action::Init { socket, deadline })) => {
            tools_exec::init(&socket.socket, Duration::from_secs(deadline))
        }
        (None, Some(Action::Serve { socket })) => tools_exec::serve(&socket.socket),
        (None, None) => return ExitCode::FAILURE,
    };
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
