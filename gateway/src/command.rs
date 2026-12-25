//! `fournil gateway`: a replica of the gateway as a process of its own, which the run pods
//! reach.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;

use store_postgres::Database;
use store_postgres::credentials::{KeyError, OpeningKey};
use tokio::net::TcpListener;

use crate::server::serve_runs;
use crate::{Gateway, GatewayError};

#[derive(Debug, clap::Args)]
pub struct Args {
    /// The address the runs reach the gateway at
    #[arg(long, env = "FOURNIL_GATEWAY_LISTEN", default_value_t = SocketAddr::from(([0, 0, 0, 0], 7080)))]
    pub listen: SocketAddr,

    /// The file holding the gateway's private key, in PEM, which opens the credentials of the
    /// runs in flight; every replica has the same, and `fournil key-pair` writes one
    #[arg(long, env = "FOURNIL_GATEWAY_PRIVATE_KEY_FILE")]
    pub private_key_file: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error(transparent)]
    Key(#[from] KeyError),
    #[error("cannot listen on {address}")]
    Bind {
        address: SocketAddr,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Gateway(#[from] GatewayError),
    #[error("the gateway stopped serving")]
    Serve(#[source] io::Error),
}

/// Serves the runs whose leases are in `database`, reached as the gateway's role, until
/// `shutdown`, then waits a while for the calls under way.
///
/// # Errors
///
/// The private key cannot be read, the address cannot be bound, or the listener fails.
pub async fn serve(
    args: Args,
    database: &Database,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), CommandError> {
    let key = OpeningKey::read(&args.private_key_file)?;
    let gateway = Gateway::new(&database.leases(), key)?;
    let address = args.listen;
    let listener = TcpListener::bind(address)
        .await
        .map_err(|source| CommandError::Bind { address, source })?;
    tracing::info!(listen = %address, "gateway serving");
    serve_runs(listener, gateway, shutdown)
        .await
        .map_err(CommandError::Serve)
}
