//! `fournil ui`: the read-only web UI, and the public API it is built on.

mod access;
// The contract declares the DTOs and queries that the handlers behind it fill and read.
#[allow(dead_code)]
mod api;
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

use std::collections::BTreeSet;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use artifact_store_local::LocalArtifactStore;
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderName, HeaderValue, Method};
use domain::config::OperatorConfig;
use domain::ports::forge::Accounts;
use event_log_jsonl::JsonlEventLog;
use tokio_util::sync::CancellationToken;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::access::Gate;
pub use crate::api::openapi;
use crate::auth::{FORGE_HEADER, ForgeAuth, SiteError};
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
    #[error("--allowed-origin `{0}` is not an origin such as https://ui.example")]
    AllowedOrigin(String),
    #[error(transparent)]
    Auth(#[from] SiteError),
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

/// The origins of `--allowed-origin`, each exactly a scheme, a host and a port when not the
/// default: a credentialed CORS answer names one origin, never a pattern.
fn allowed_origins(values: &[String]) -> Result<BTreeSet<String>, ServeError> {
    values
        .iter()
        .map(|value| {
            let refused = || ServeError::AllowedOrigin(value.clone());
            let url = url::Url::parse(value).map_err(|_| refused())?;
            let origin = url.origin().ascii_serialization();
            if matches!(url.scheme(), "http" | "https") && origin == *value {
                Ok(origin)
            } else {
                Err(refused())
            }
        })
        .collect()
}

/// Credentialed CORS for `origins` only, closed without any.
fn cors(origins: &BTreeSet<String>) -> Option<CorsLayer> {
    if origins.is_empty() {
        return None;
    }
    let origins = origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect::<Vec<_>>();
    Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_credentials(true)
            .allow_methods([Method::GET, Method::DELETE])
            .allow_headers([
                AUTHORIZATION,
                HeaderName::from_static(FORGE_HEADER),
                HeaderName::from_static("last-event-id"),
            ])
            .max_age(Duration::from_mins(10)),
    )
}

/// The UI's whole HTTP surface: the API under `/api/v1` behind the gate and CORS, its
/// reference, the login flow under `--auth forge`, and the single-page app; under
/// `--auth none`, for loopback hosts only.
fn app<F: Accounts + 'static>(
    state: AppState,
    auth: Option<Arc<ForgeAuth<F>>>,
    cors: Option<CorsLayer>,
) -> axum::Router {
    let mode = state.auth();
    let login = auth.clone().map_or_else(axum::Router::new, auth::routes);
    let api = api::surface(state, |routes| {
        let routes = match auth {
            Some(auth) => routes.layer(axum::middleware::from_fn_with_state(
                auth,
                access::authenticate::<F>,
            )),
            None => routes,
        };
        match cors {
            Some(cors) => routes.layer(cors),
            None => routes,
        }
    });
    let app = api.merge(login).merge(web::routes());
    match mode {
        AuthMode::None => app.layer(axum::middleware::from_fn(host::loopback_only)),
        AuthMode::Forge => app,
    }
}

/// Serves the UI and its API until `shutdown` completes: indexes the event log in the
/// configuration's state directory, follows it, and polls `forges` for the tickets' state.
/// Under `--auth forge`, `forges` also tells who people are and what they may read.
///
/// # Errors
///
/// Settings [`Args::check`] refuses, an allowed origin that is no origin, a session key or an
/// OAuth client secret it cannot read, an event log it cannot read, an address it cannot
/// listen on, or a server failure.
pub async fn serve<F: ForgeReader>(
    args: Args,
    config: OperatorConfig,
    forges: F,
    artifacts: LocalArtifactStore,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    args.check()?;
    let origins = allowed_origins(&args.allowed_origins)?;
    let forges = Arc::new(forges);
    let auth = match (args.auth, args.public_url.as_deref()) {
        (AuthMode::Forge, Some(public_url)) => {
            if public_url.starts_with("http://") && !args.listen.ip().is_loopback() {
                tracing::warn!(
                    public_url,
                    "the public URL is not https: session cookies travel unencrypted"
                );
            }
            Some(Arc::new(ForgeAuth::new(
                Arc::clone(&forges),
                &config,
                public_url,
                &origins,
                args.session_key_file.as_deref(),
            )?))
        }
        (AuthMode::Forge, None) => return Err(ServeError::NoPublicUrl),
        (AuthMode::None, _) => None,
    };
    let gate = auth.as_ref().map_or(Gate::Open, |a| Gate::Forge(a.site()));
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
        allowed_origins = origins.len(),
        projects = state.config().projects.len(),
        events = state.index().events().len(),
        "serving the UI"
    );
    let following = tokio::spawn(follow_log(state.clone(), log));
    let polling = tokio::spawn(poll_forges(state.clone(), forges));
    let stop = stopping.clone();
    let served = axum::serve(listener, app(state.clone(), auth, cors(&origins)))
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

async fn poll_forges(state: AppState, forges: Arc<impl ForgeReader>) {
    let interval = state.config().timing.poll_interval;
    loop {
        let started = std::time::Instant::now();
        tokio::select! {
            () = state.stopping().cancelled() => return,
            () = forge::poll(&*forges, state.config(), state.index_lock(), state.forge_lock()) => {}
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
    async fn refuses_a_session_key_shorter_than_32_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("session.key");
        std::fs::write(&key, [7; 16]).unwrap();
        let mut args = args("127.0.0.1:0", AuthMode::Forge, Some("https://ui.example"));
        args.session_key_file = Some(key);

        let served = serve(
            args,
            testing::config(dir.path()),
            forge::tests::forge_tracking(Vec::new()),
            store(&dir),
            std::future::pending(),
        )
        .await;

        assert!(
            matches!(
                served,
                Err(ServeError::Auth(SiteError::SessionKey {
                    source: auth::cookie::KeyError::TooShort(16),
                    ..
                }))
            ),
            "{served:?}"
        );
    }

    #[test]
    fn refuses_an_allowed_origin_that_is_more_than_an_origin() {
        let values = ["https://ui.example/app".to_owned()];

        let origins = allowed_origins(&values);

        assert!(matches!(origins, Err(ServeError::AllowedOrigin(_))));
    }

    #[test]
    fn refuses_a_wildcard_allowed_origin() {
        let values = ["*".to_owned()];

        let origins = allowed_origins(&values);

        assert!(matches!(origins, Err(ServeError::AllowedOrigin(_))));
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
