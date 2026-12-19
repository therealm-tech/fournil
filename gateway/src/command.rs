//! `fournil gateway`: the gateway as a process of its own, which the run pods reach on one
//! address and fournil drives on another.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use domain::secret::Secret;
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::control::{CONTROL_TOKEN_BYTES, control_router};
use crate::server::{PATH, serve_runs};
use crate::{Gateway, GatewayError};

#[derive(Debug, clap::Args)]
pub struct Args {
    /// The address the runs reach the gateway at
    #[arg(long, env = "FOURNIL_GATEWAY_LISTEN", default_value_t = SocketAddr::from(([0, 0, 0, 0], 7080)))]
    pub listen: SocketAddr,

    /// The URL the runs reach that address at, such as a Service's:
    /// `http://fournil-gateway.fournil.svc:7080`
    #[arg(long, env = "FOURNIL_GATEWAY_URL")]
    pub url: String,

    /// The address fournil drives the gateway at
    #[arg(long, env = "FOURNIL_GATEWAY_CONTROL_LISTEN", default_value_t = SocketAddr::from(([0, 0, 0, 0], 7081)))]
    pub control_listen: SocketAddr,

    /// The file holding the token fournil drives the gateway with, at least 32 bytes after
    /// its trailing newline is dropped
    #[arg(long, env = "FOURNIL_GATEWAY_CONTROL_TOKEN_FILE")]
    pub control_token_file: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error("cannot read the control token {}", .path.display())]
    TokenFile {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the control token {} holds fewer than {CONTROL_TOKEN_BYTES} bytes", .0.display())]
    ShortToken(PathBuf),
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

/// The control token in `path`, without its trailing newline.
///
/// # Errors
///
/// The file cannot be read, or holds fewer than [`CONTROL_TOKEN_BYTES`] bytes.
pub fn read_control_token(path: &Path) -> Result<Secret, CommandError> {
    let token = std::fs::read_to_string(path).map_err(|source| CommandError::TokenFile {
        path: path.to_owned(),
        source,
    })?;
    let token = token.trim_end_matches(['\r', '\n']);
    if token.len() < CONTROL_TOKEN_BYTES {
        return Err(CommandError::ShortToken(path.to_owned()));
    }
    Ok(Secret::new(token))
}

async fn bind(address: SocketAddr) -> Result<TcpListener, CommandError> {
    TcpListener::bind(address)
        .await
        .map_err(|source| CommandError::Bind { address, source })
}

/// Serves the gateway to the runs and its control API to fournil until `shutdown`; the runs
/// still open then lose their model.
///
/// # Errors
///
/// The control token cannot be read, an address cannot be bound, or a listener fails.
pub async fn serve(
    args: Args,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), CommandError> {
    let token = read_control_token(&args.control_token_file)?;
    let gateway = Gateway::new(format!("{}{PATH}", args.url.trim_end_matches('/')))?;
    let models = bind(args.listen).await?;
    let control = bind(args.control_listen).await?;
    let (stop, stopped) = watch::channel(false);
    tokio::spawn(async move {
        shutdown.await;
        stop.send_replace(true);
    });
    let until = |mut stopped: watch::Receiver<bool>| async move {
        let _ = stopped.wait_for(|stopped| *stopped).await;
    };
    tracing::info!(listen = %args.listen, url = args.url, control = %args.control_listen, "gateway serving");
    let served = tokio::try_join!(
        serve_runs(models, gateway.clone(), until(stopped.clone())),
        axum::serve(control, control_router(gateway, &token))
            .with_graceful_shutdown(until(stopped))
            .into_future(),
    );
    served.map(|_| ()).map_err(CommandError::Serve)
}
