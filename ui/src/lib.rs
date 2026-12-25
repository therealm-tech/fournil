//! `fournil ui`: the read-only web UI, and the public API it is built on.

mod access;
// The contract declares the DTOs and queries that the handlers behind it fill and read.
#[allow(dead_code)]
mod api;
mod auth;
mod connections;
mod docs;
#[allow(dead_code)]
mod error;
mod forge;
mod index;
mod models;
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
use axum::http::{HeaderName, HeaderValue, Method};
use domain::config::OperatorConfig;
use domain::ports::event_log::Position;
use store_postgres::accounts::{Accounts, StoreError, StoreResult};
use store_postgres::event_log::{Appends, PgEventLog, StoredEvent};
use store_postgres::observations::Observations;
use tokio_util::sync::CancellationToken;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::access::Gate;
pub use crate::api::openapi;
use crate::auth::{Auth, Settings, SiteError, password::Hasher};
pub use crate::connections::HttpConnectionCheck;
use crate::forge::ForgeSnapshot;
use crate::index::LoggedEvent;
pub use crate::models::{CatalogueModel, ModelCatalogue};
use crate::state::AppState;

/// How often the UI looks for a new pass over the forges in the database.
const OBSERVATIONS_POLL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, clap::Args)]
pub struct Args {
    /// The address the UI listens on
    #[arg(long, env = "FOURNIL_UI_LISTEN", default_value_t = SocketAddr::from(([127, 0, 0, 1], 8080)))]
    pub listen: SocketAddr,

    /// The URL people reach the UI at, which login providers send them back to and links
    /// point at; `http://` and the listen address by default, on a loopback address only
    #[arg(long, env = "FOURNIL_UI_PUBLIC_URL")]
    pub public_url: Option<String>,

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

    /// The header the reverse proxy in front writes the client's address in, such as
    /// `X-Forwarded-For`, its last entry read; without it, the connection's address. The
    /// failed-login limits count per address
    #[arg(long, env = "FOURNIL_UI_CLIENT_IP_HEADER")]
    pub client_ip_header: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("--public-url is needed on {0}, which is no loopback address")]
    NoPublicUrl(SocketAddr),
    #[error("--client-ip-header `{0}` is no header name")]
    ClientIpHeader(String),
    #[error("--allowed-origin `{0}` is not an origin such as https://ui.example")]
    AllowedOrigin(String),
    #[error(transparent)]
    Auth(#[from] SiteError),
    #[error(transparent)]
    CredentialsKey(#[from] store_postgres::credentials::KeyError),
    #[error("cannot build the HTTP client that checks model providers")]
    Http(#[source] reqwest::Error),
    #[error("cannot read the event log")]
    EventLog(#[source] StoreError),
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
    /// The public URL, `http://` and the listen address on a loopback address.
    ///
    /// # Errors
    ///
    /// No public URL on any other address.
    pub fn public_url(&self) -> Result<String, ServeError> {
        match &self.public_url {
            Some(url) => Ok(url.clone()),
            None if self.listen.ip().is_loopback() => Ok(format!("http://{}", self.listen)),
            None => Err(ServeError::NoPublicUrl(self.listen)),
        }
    }

    fn client_ip_header(&self) -> Result<Option<HeaderName>, ServeError> {
        self.client_ip_header
            .as_deref()
            .map(|name| {
                HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| ServeError::ClientIpHeader(name.to_owned()))
            })
            .transpose()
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
            .allow_headers([HeaderName::from_static("last-event-id")])
            .max_age(Duration::from_mins(10)),
    )
}

/// The UI's whole HTTP surface: the API under `/api/v1` behind CORS and, with accounts, the
/// reading of who is asking, its reference, the providers' login flow, and the single-page
/// app.
fn app(state: AppState, cors: Option<CorsLayer>) -> axum::Router {
    let auth = match state.gate() {
        Gate::Accounts(auth) => Some(Arc::clone(auth)),
        #[cfg(test)]
        Gate::As(_) | Gate::Seated(..) => None,
    };
    let login = auth.clone().map_or_else(axum::Router::new, auth::routes);
    let api = api::surface(state, |routes| {
        let routes = match auth {
            Some(auth) => routes.layer(axum::middleware::from_fn_with_state(
                auth,
                access::authenticate,
            )),
            None => routes,
        };
        match cors {
            Some(cors) => routes.layer(cors),
            None => routes,
        }
    });
    api.merge(login).merge(web::routes())
}

/// Serves the UI and its API until `shutdown` completes: writes the configuration's super
/// admin to `accounts`, reads the Anthropic models of `catalogue` once, indexes the event log
/// of the database, follows it, and follows there what `fournil standalone` reads of the forges.
///
/// # Errors
///
/// No public URL off loopback, an allowed origin that is no origin, a session key, a model
/// credentials key, a login provider's secret or the super admin's password it cannot read, a
/// database that fails, an event log it cannot read, an address it cannot listen on, or a
/// server failure.
pub async fn serve(
    args: Args,
    config: OperatorConfig,
    catalogue: &impl ModelCatalogue,
    artifacts: LocalArtifactStore,
    accounts: Accounts,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    let public_url = args.public_url()?;
    let origins = allowed_origins(&args.allowed_origins)?;
    if public_url.starts_with("http://") && !args.listen.ip().is_loopback() {
        tracing::warn!(
            public_url,
            "the public URL is not https: passwords and session cookies travel unencrypted"
        );
    }
    let settings = Settings {
        public_url: &public_url,
        allowed_origins: &origins,
        session_key_file: args.session_key_file.as_deref(),
        client_ip_header: args.client_ip_header()?,
        https_only: true,
    };
    let observations = accounts.observations();
    let log = accounts.event_log();
    let auth = Arc::new(Auth::new(
        &settings,
        &config.auth,
        accounts,
        Hasher::default(),
    )?);
    auth.upsert_super_admin().await?;
    let key = if let Some(path) = &config.model_providers.public_key_file {
        Some(store_postgres::credentials::SealingKey::read(path)?)
    } else {
        tracing::info!(
            "no `model_providers.public_key_file`: model providers cannot be created or changed"
        );
        None
    };
    let models =
        models::Models::new(key, models::anthropic_models(catalogue)).map_err(ServeError::Http)?;
    let stopping = CancellationToken::new();
    let state = AppState::new(
        config,
        Gate::Accounts(auth),
        artifacts,
        models,
        stopping.clone(),
    );
    // Before the first read, so that nothing appended in between is missed.
    let appends = log.appends().await.map_err(ServeError::EventLog)?;
    let read = read_log(&state, &log, Position::default())
        .await
        .map_err(ServeError::EventLog)?;
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|source| ServeError::Listen {
            addr: args.listen,
            source,
        })?;
    tracing::info!(
        listen = %args.listen,
        public_url,
        allowed_origins = origins.len(),
        projects = state.config().projects.len(),
        events = state.index().events().len(),
        "serving the UI"
    );
    let following = tokio::spawn(follow_log(state.clone(), log, appends, read));
    let observing = tokio::spawn(follow_observations(state.clone(), observations));
    let stop = stopping.clone();
    let app = app(state.clone(), cors(&origins));
    let served = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        tracing::info!("stopping the UI");
        // Ends the update streams, which would otherwise keep the server draining.
        stop.cancel();
    })
    .await;
    stopping.cancel();
    for task in [following, observing] {
        if let Err(error) = task.await {
            tracing::warn!(%error, "a task of the UI did not stop cleanly");
        }
    }
    served.map_err(ServeError::Serve)
}

/// Reads what the log gained since `position` into the index, and says where the reading
/// stands.
async fn read_log(
    state: &AppState,
    log: &PgEventLog,
    mut position: Position,
) -> StoreResult<Position> {
    loop {
        let events = log.after(position).await?;
        let end = events.last().map(|event| event.position);
        let gained = events.iter().filter_map(logged).collect();
        state.ingest(gained, jiff::Timestamp::now());
        match end {
            Some(end) => position = end,
            None => return Ok(position),
        }
    }
}

fn logged(stored: &StoredEvent) -> Option<LoggedEvent> {
    serde_json::from_str(&stored.document)
        .and_then(LoggedEvent::parse)
        .inspect_err(|error| {
            tracing::warn!(position = stored.position.0, %error, "skipping an event that does not read");
        })
        .ok()
}

async fn follow_log(
    state: AppState,
    log: PgEventLog,
    mut appends: Appends,
    mut position: Position,
) {
    loop {
        tokio::select! {
            () = state.stopping().cancelled() => return,
            () = appends.wait() => {}
        }
        match read_log(&state, &log, position).await {
            Ok(read) => position = read,
            Err(error) => tracing::warn!(%error, "cannot read the event log"),
        }
    }
}

async fn follow_observations(state: AppState, observations: Observations) {
    let mut seen = None;
    loop {
        match newer(&observations, seen).await {
            Ok(Some((pass, snapshot))) => {
                state.observe(snapshot);
                seen = Some(pass);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "cannot read what the forges said, showing the previous pass");
            }
        }
        tokio::select! {
            () = state.stopping().cancelled() => return,
            () = tokio::time::sleep(OBSERVATIONS_POLL) => {}
        }
    }
}

/// The last pass over the forges and what it left, unless it is `seen`.
async fn newer(
    observations: &Observations,
    seen: Option<jiff::Timestamp>,
) -> StoreResult<Option<(jiff::Timestamp, ForgeSnapshot)>> {
    let Some(pass) = observations.last_pass().await?.filter(|p| Some(*p) != seen) else {
        return Ok(None);
    };
    let snapshot: ForgeSnapshot = observations.all().await?.into_iter().collect();
    tracing::debug!(%pass, "observations read");
    Ok(Some((pass, snapshot)))
}

#[cfg(test)]
mod tests;
