//! `fournil broker`: a replica of the broker as a process of its own, which the runs reach.

use std::io;
use std::net::SocketAddr;

use store_postgres::Database;
use tokio_util::sync::CancellationToken;

use crate::MessageBroker;
use crate::server::{bind, serve_runs};

#[derive(Debug, clap::Args)]
pub struct Args {
    /// The address the runs reach the broker at
    #[arg(long, env = "FOURNIL_BROKER_LISTEN", default_value_t = SocketAddr::from(([0, 0, 0, 0], 7070)))]
    pub listen: SocketAddr,
}

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error(
        "the configuration names no broker for the runs to reach: `fournil broker` serves the one \
         of `[runner.kubernetes]` or `[runner.docker]`"
    )]
    NoEndpoint,
    #[error("cannot listen on {address}")]
    Bind {
        address: SocketAddr,
        #[source]
        source: io::Error,
    },
    #[error("the broker stopped serving")]
    Serve(#[source] io::Error),
}

/// Serves the runs whose accesses are in `database`, reached as the broker's role, until
/// `shutdown`. The runs name it by `base`, the URL of the configuration.
///
/// # Errors
///
/// No `base`, an address that cannot be bound, or a listener that fails.
pub async fn serve(
    args: &Args,
    base: Option<&str>,
    database: &Database,
    shutdown: CancellationToken,
) -> Result<(), CommandError> {
    let address = args.listen;
    let base = base.ok_or(CommandError::NoEndpoint)?;
    let (listener, url) = bind(address, base)
        .await
        .map_err(|source| CommandError::Bind { address, source })?;
    let broker = MessageBroker::new(&database.broker(), url);
    serve_runs(listener, broker, shutdown)
        .await
        .map_err(CommandError::Serve)
}
