//! `fournil ui`: the read-only web UI, and the public API it is built on.

mod access;
// The contract declares the DTOs and queries that the handlers behind it fill and read.
#[allow(dead_code)]
mod api;
#[allow(dead_code)]
mod auth;
mod docs;
#[allow(dead_code)]
mod error;
mod forge;
mod host;
mod index;
mod state;
#[cfg(test)]
mod testing;
mod transcript;
mod view;
mod web;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use artifact_store_local::LocalArtifactStore;
use domain::config::OperatorConfig;
use event_log_jsonl::JsonlEventLog;
use tokio_util::sync::CancellationToken;

use crate::access::Gate;
pub use crate::api::openapi;
pub use crate::forge::ForgeReader;
use crate::index::LogFile;
use crate::state::AppState;

/// How often the UI looks for the lines the event log gained.
const LOG_POLL: Duration = Duration::from_millis(500);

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
    #[error("--auth forge is not available: run the UI with --auth none on a loopback address")]
    ForgeAuthUnavailable,
    #[error("cannot read the event log {path}")]
    EventLog {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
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

/// Serves the UI and its API until `shutdown` completes: indexes the event log in the
/// configuration's state directory, follows it, and polls `forges` for the tickets' state.
///
/// # Errors
///
/// Settings [`Args::check`] refuses, `--auth forge`, an event log it cannot read, an address
/// it cannot listen on, or a server failure.
pub async fn serve(
    args: Args,
    config: OperatorConfig,
    forges: impl ForgeReader,
    artifacts: LocalArtifactStore,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    args.check()?;
    let gate = match args.auth {
        AuthMode::None => Gate::Open,
        AuthMode::Forge => return Err(ServeError::ForgeAuthUnavailable),
    };
    let stopping = CancellationToken::new();
    let log = LogFile::new(config.state_dir.join(JsonlEventLog::FILE_NAME));
    let state = AppState::new(config, args.auth, gate, artifacts, stopping.clone());
    let (log, read) = read_log(&state, log).await;
    read.map_err(|source| ServeError::EventLog {
        path: log.path().to_owned(),
        source,
    })?;
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|source| ServeError::Listen {
            addr: args.listen,
            source,
        })?;
    tracing::info!(
        listen = %args.listen,
        auth = ?args.auth,
        projects = state.config().projects.len(),
        events = state.index().events().len(),
        "serving the UI"
    );
    let following = tokio::spawn(follow_log(state.clone(), log));
    let polling = tokio::spawn(poll_forges(state.clone(), forges));
    let stop = stopping.clone();
    let served = axum::serve(listener, api::router(state))
        .with_graceful_shutdown(async move {
            shutdown.await;
            tracing::info!("stopping the UI");
            // Ends the update streams, which would otherwise keep the server draining.
            stop.cancel();
        })
        .await;
    stopping.cancel();
    for task in [following, polling] {
        if let Err(error) = task.await {
            tracing::warn!(%error, "a task of the UI did not stop cleanly");
        }
    }
    served.map_err(ServeError::Serve)
}

/// Reads what the log gained into the index, and hands back where the reading stands.
async fn read_log(state: &AppState, mut log: LogFile) -> (LogFile, std::io::Result<()>) {
    let path = log.path().to_owned();
    let read = tokio::task::spawn_blocking(move || {
        let gained = log.read_new();
        (log, gained)
    })
    .await;
    match read {
        Ok((log, Ok(gained))) => {
            state.ingest(gained, jiff::Timestamp::now());
            (log, Ok(()))
        }
        Ok((log, Err(error))) => (log, Err(error)),
        Err(error) => (LogFile::new(path), Err(std::io::Error::other(error))),
    }
}

async fn follow_log(state: AppState, mut log: LogFile) {
    loop {
        tokio::select! {
            () = state.stopping().cancelled() => return,
            () = tokio::time::sleep(LOG_POLL) => {}
        }
        let (read, result) = read_log(&state, log).await;
        if let Err(error) = result {
            tracing::warn!(path = %read.path().display(), %error, "cannot read the event log");
        }
        log = read;
    }
}

async fn poll_forges(state: AppState, forges: impl ForgeReader) {
    let interval = state.config().timing.poll_interval;
    loop {
        let started = std::time::Instant::now();
        tokio::select! {
            () = state.stopping().cancelled() => return,
            () = forge::poll(&forges, state.config(), state.index_lock(), state.forge_lock()) => {}
        }
        tracing::debug!(took = ?started.elapsed(), "forges polled");
        tokio::select! {
            () = state.stopping().cancelled() => return,
            () = tokio::time::sleep(interval) => {}
        }
    }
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

    fn store(dir: &tempfile::TempDir) -> LocalArtifactStore {
        LocalArtifactStore::new(dir.path().join("artifacts")).unwrap()
    }

    #[tokio::test]
    async fn refuses_to_serve_forge_logins() {
        let dir = tempfile::tempdir().unwrap();
        let args = args("127.0.0.1:0", AuthMode::Forge, Some("https://ui.example"));

        let served = serve(
            args,
            testing::config(dir.path()),
            forge::tests::forge_tracking(Vec::new()),
            store(&dir),
            std::future::pending(),
        )
        .await;

        assert!(matches!(served, Err(ServeError::ForgeAuthUnavailable)));
    }

    #[tokio::test]
    async fn stops_once_shutdown_completes() {
        let dir = tempfile::tempdir().unwrap();
        let args = args("127.0.0.1:0", AuthMode::None, None);

        let served = serve(
            args,
            testing::config(dir.path()),
            forge::tests::forge_tracking(Vec::new()),
            store(&dir),
            std::future::ready(()),
        )
        .await;

        assert!(served.is_ok(), "{served:?}");
    }

    #[test]
    fn refuses_forge_logins_without_a_public_url() {
        let args = args("0.0.0.0:8080", AuthMode::Forge, None);

        let checked = args.check();

        assert!(matches!(checked, Err(ServeError::NoPublicUrl)));
    }
}
