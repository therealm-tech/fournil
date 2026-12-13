//! `fournil ui`: the read-only web UI, and the public API it is built on.

// The contract declares the DTOs and queries that the handlers behind it fill and read.
#[allow(dead_code)]
mod api;
#[allow(dead_code)]
mod auth;
mod docs;
#[allow(dead_code)]
mod error;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;

use domain::config::OperatorConfig;

pub use api::router;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum AuthMode {
    /// People log in on their forge, and see the repositories they can read there
    Forge,
    /// Anyone who reaches the UI sees everything: only allowed on a loopback address
    None,
}

#[derive(Debug, Clone, clap::Args)]
pub struct Args {
    /// The address the UI listens on
    #[arg(long, env = "FOURNIL_UI_LISTEN", default_value_t = SocketAddr::from(([127, 0, 0, 1], 8080)))]
    pub listen: SocketAddr,

    /// The URL people reach the UI at, which the forges send them back to after they log in
    #[arg(long, env = "FOURNIL_UI_PUBLIC_URL")]
    pub public_url: Option<String>,

    /// How people prove who they are
    #[arg(long, env = "FOURNIL_UI_AUTH", value_enum, default_value_t = AuthMode::Forge)]
    pub auth: AuthMode,

    /// The key that signs session cookies, at least 32 random bytes; without it, a key drawn
    /// at start-up, so that a restart logs everyone out
    #[arg(long, env = "FOURNIL_UI_SESSION_KEY_FILE")]
    pub session_key_file: Option<PathBuf>,

    /// An origin whose pages may call the API from a browser, with the person's session
    #[arg(
        long = "allowed-origin",
        env = "FOURNIL_UI_ALLOWED_ORIGINS",
        value_delimiter = ','
    )]
    pub allowed_origins: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("--auth none is only allowed on a loopback address, not {0}")]
    OpenWithoutAuth(SocketAddr),
    #[error("--auth forge needs --public-url, where the forges send people back after login")]
    NoPublicUrl,
    #[error("cannot listen on {addr}")]
    Listen {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("the server stopped")]
    Serve(#[source] std::io::Error),
}

impl Args {
    /// # Errors
    ///
    /// No authentication on an address other than loopback, or forge logins with no public
    /// URL to come back to.
    pub fn check(&self) -> Result<(), ServeError> {
        match self.auth {
            AuthMode::None if !self.listen.ip().is_loopback() => {
                Err(ServeError::OpenWithoutAuth(self.listen))
            }
            AuthMode::Forge if self.public_url.is_none() => Err(ServeError::NoPublicUrl),
            _ => Ok(()),
        }
    }
}

/// Serves the UI and its API until `shutdown` completes.
///
/// # Errors
///
/// Settings [`Args::check`] refuses, an address it cannot listen on, or a server failure.
pub async fn serve(
    args: Args,
    config: OperatorConfig,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    args.check()?;
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|source| ServeError::Listen {
            addr: args.listen,
            source,
        })?;
    tracing::info!(
        listen = %args.listen,
        auth = ?args.auth,
        projects = config.projects.len(),
        "serving the UI"
    );
    axum::serve(listener, router())
        .with_graceful_shutdown(shutdown)
        .await
        .map_err(ServeError::Serve)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(listen: &str, auth: AuthMode, public_url: Option<&str>) -> Args {
        Args {
            listen: listen.parse().unwrap(),
            public_url: public_url.map(str::to_owned),
            auth,
            session_key_file: None,
            allowed_origins: Vec::new(),
        }
    }

    #[test]
    fn allows_no_authentication_on_loopback() {
        let args = args("127.0.0.1:8080", AuthMode::None, None);

        let checked = args.check();

        assert!(checked.is_ok(), "{checked:?}");
    }

    #[test]
    fn refuses_no_authentication_on_a_routable_address() {
        let args = args("0.0.0.0:8080", AuthMode::None, None);

        let checked = args.check();

        assert!(matches!(checked, Err(ServeError::OpenWithoutAuth(_))));
    }

    #[test]
    fn refuses_forge_logins_without_a_public_url() {
        let args = args("0.0.0.0:8080", AuthMode::Forge, None);

        let checked = args.check();

        assert!(matches!(checked, Err(ServeError::NoPublicUrl)));
    }
}
