//! Who is asking: the browser's login on each forge (OAuth with `state` and PKCE), the session
//! cookie it leaves, the forge tokens of API clients, and what each identity may read. The
//! login flow redirects instead of answering JSON, so it stays out of the API's reference.

pub mod cache;
pub mod cookie;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, LOCATION, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use domain::config::OperatorConfig;
use domain::ports::PortError;
use domain::ports::forge::{Accounts, AuthorizationGrant, AuthorizationRequest, ForgeAccount};
use domain::repo::{ForgeId, RepoRef};
use domain::secret::Secret;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use tracing::{debug, info, warn};
use url::Url;

use self::cache::Cache;
use self::cookie::{Keys, Scope};
use crate::access::{Caller, Viewer};
use crate::error::ApiError;

/// The session cookie's name when the public URL is `http`.
pub const SESSION_COOKIE: &str = "fournil_session";
/// The session cookie's name when the public URL is `https`: the `__Host-` prefix makes the
/// browser refuse it unless it is `Secure`, for `Path=/` and with no `Domain`, so a sibling
/// subdomain cannot set one of its own over it.
pub const SECURE_SESSION_COOKIE: &str = "__Host-fournil_session";
const LOGIN_COOKIE: &str = "fournil_login";
const SECURE_LOGIN_COOKIE: &str = "__Host-fournil_login";
/// The header naming the forge of the bearer token.
pub const FORGE_HEADER: &str = "fournil-forge";

/// How long a login lasts before the person logs in again.
const SESSION_LIFETIME: SignedDuration = SignedDuration::from_hours(8);
/// How long the forge's authorization page may take.
const LOGIN_LIFETIME: SignedDuration = SignedDuration::from_mins(10);
/// How long a forge's answer about a token or an account's access holds: a person removed
/// from a repository stops seeing it within this delay.
const CACHE_LIFETIME: SignedDuration = SignedDuration::from_mins(5);
/// The longest `returnTo` taken.
const RETURN_TO_LIMIT: usize = 2048;

/// Where the UI is served, and what of it does not depend on the forges' adapters.
#[derive(Debug)]
pub struct Site {
    public_url: Url,
    secure: bool,
    /// The public URL's origin and those of `--allowed-origin`.
    origins: BTreeSet<String>,
    /// The forges with an OAuth client, which a person can log in to.
    logins: BTreeSet<ForgeId>,
    revoked: Revoked,
}

/// The sessions logged out of, by id, each until its cookie would have expired anyway. Held in
/// memory: a restart forgets it.
#[derive(Debug, Default)]
struct Revoked(std::sync::Mutex<BTreeMap<String, i64>>);

impl Revoked {
    fn add(&self, session: &SessionId, now: Timestamp) {
        let mut revoked = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        revoked.retain(|_, until| *until > now.as_second());
        revoked.insert(session.id.clone(), session.until);
    }

    fn contains(&self, id: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(id)
    }
}

/// An `Authorization: Bearer` token, the account it belongs to, and its SHA-256, which the
/// caches are keyed by.
struct Bearer {
    account: ForgeAccount,
    token: Secret,
    digest: [u8; 32],
}

/// The session a request's cookie carries, and when its last identity expires.
#[derive(Debug, Clone)]
pub struct SessionId {
    id: String,
    until: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum SiteError {
    #[error("the public URL `{0}` is not an http:// or https:// URL without query or fragment")]
    PublicUrl(String),
    #[error("cannot read the session key {path}")]
    SessionKeyFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the session key {path} is unusable")]
    SessionKey {
        path: PathBuf,
        #[source]
        source: cookie::KeyError,
    },
    #[error("cannot draw a session key")]
    RandomKey(#[source] cookie::KeyError),
    #[error("cannot read the OAuth client secret of the forge `{forge}` from {path}")]
    ClientSecret {
        forge: ForgeId,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl Site {
    /// # Errors
    ///
    /// A public URL that is not a plain `http` or `https` URL.
    pub fn new(
        public_url: &str,
        allowed_origins: &BTreeSet<String>,
        logins: BTreeSet<ForgeId>,
    ) -> Result<Self, SiteError> {
        let invalid = || SiteError::PublicUrl(public_url.to_owned());
        let url = Url::parse(public_url).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "http" | "https")
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid());
        }
        let mut origins = allowed_origins.clone();
        origins.insert(url.origin().ascii_serialization());
        Ok(Self {
            secure: url.scheme() == "https",
            public_url: url,
            origins,
            logins,
            revoked: Revoked::default(),
        })
    }

    /// Refuses the session from now on, wherever its cookie is still held.
    pub fn revoke(&self, session: &SessionId) {
        self.revoked.add(session, Timestamp::now());
        debug!("revoked a session");
    }

    /// The public URL with `segments` appended to its path.
    fn url(&self, segments: &[&str]) -> String {
        let mut url = self.public_url.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(segments);
        }
        url.into()
    }

    /// Where a browser starts the login on `forge`, `None` with no OAuth client for it.
    #[must_use]
    pub fn login_url(&self, forge: &ForgeId) -> Option<String> {
        self.logins
            .contains(forge)
            .then(|| self.url(&["auth", &forge.0, "login"]))
    }

    fn callback_url(&self, forge: &ForgeId) -> String {
        self.url(&["auth", &forge.0, "callback"])
    }

    /// `path`, a path of the UI checked by [`return_path`], under the public URL.
    fn page(&self, path: &str) -> String {
        format!("{}{path}", self.public_url.as_str().trim_end_matches('/'))
    }

    #[must_use]
    pub fn session_scope(&self) -> Scope {
        Scope {
            name: if self.secure {
                SECURE_SESSION_COOKIE
            } else {
                SESSION_COOKIE
            },
            path: "/",
            secure: self.secure,
        }
    }

    /// `Path=/` like the session's: the UI may be served under a path of its public URL.
    fn login_scope(&self) -> Scope {
        Scope {
            name: if self.secure {
                SECURE_LOGIN_COOKIE
            } else {
                LOGIN_COOKIE
            },
            path: "/",
            secure: self.secure,
        }
    }

    /// Whether a request that changes the session comes from the UI or an allowed origin:
    /// its `Origin` when the browser sent one, else its `Sec-Fetch-Site`. A client sending
    /// neither is no browser, and no other site can make it send a cookie.
    #[must_use]
    pub fn same_site(&self, headers: &HeaderMap) -> bool {
        if let Some(origin) = headers.get(ORIGIN) {
            return origin.to_str().is_ok_and(|o| self.origins.contains(o));
        }
        !matches!(
            headers.get("sec-fetch-site").map(HeaderValue::as_bytes),
            Some(b"cross-site" | b"same-site")
        )
    }
}

/// One identity of the session cookie.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionIdentity {
    forge: String,
    id: u64,
    login: String,
    /// When it expires, in seconds since the epoch.
    until: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct SessionCookie {
    /// Random, so that logging out revokes this session and no other.
    id: String,
    identities: Vec<SessionIdentity>,
}

/// The login in progress, bound to the browser that started it.
#[derive(Serialize, Deserialize)]
struct LoginCookie {
    forge: String,
    state: String,
    verifier: String,
    return_to: String,
    until: i64,
}

/// The session of the request's cookie, and its identities still valid at `now`, one per
/// forge; `None` without a valid cookie, or for a session logged out of.
fn session(
    headers: &HeaderMap,
    keys: &Keys,
    site: &Site,
    now: Timestamp,
) -> Option<(SessionId, BTreeMap<ForgeId, SessionIdentity>)> {
    let session = cookie::values(headers, site.session_scope().name)
        .find_map(|value| cookie::open::<SessionCookie>(&keys.session, value))
        .filter(|session| !site.revoked.contains(&session.id))?;
    let until = session.identities.iter().map(|i| i.until).max()?;
    let identities = session
        .identities
        .into_iter()
        .filter(|i| i.until > now.as_second())
        .map(|i| (ForgeId(i.forge.clone()), i))
        .collect();
    Some((
        SessionId {
            id: session.id,
            until,
        },
        identities,
    ))
}

/// `returnTo` when it is a path of the UI: one leading `/`, then visible ASCII with no
/// backslash, which browsers read as a slash. Anything else could send the browser to another
/// site once logged in.
fn return_path(value: Option<&str>) -> Result<String, ApiError> {
    let Some(path) = value else {
        return Ok("/".to_owned());
    };
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.len() > RETURN_TO_LIMIT
        || !path.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
    {
        return Err(ApiError::BadRequest(
            "`returnTo` must be a path of the UI".into(),
        ));
    }
    Ok(path.to_owned())
}

/// The PKCE `S256` challenge of `verifier` (RFC 7636 §4.2).
fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn same(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

struct Client {
    id: String,
    secret: Secret,
}

/// The `--auth forge` gate: the login flow, the session cookie, forge tokens, and what each
/// identity may read, asked of `F` with fournil's own credentials and cached a few minutes.
pub struct ForgeAuth<F> {
    forge_api: Arc<F>,
    site: Arc<Site>,
    keys: Keys,
    clients: BTreeMap<ForgeId, Client>,
    forges: BTreeSet<ForgeId>,
    /// The managed repositories of each forge: all a person may be shown.
    repositories: BTreeMap<ForgeId, Vec<RepoRef>>,
    /// By forge and SHA-256 of the token, never the token.
    tokens: Cache<(ForgeId, [u8; 32]), ForgeAccount>,
    /// What each token itself reads, by forge and SHA-256 of the token.
    token_access: Cache<(ForgeId, [u8; 32]), BTreeSet<RepoRef>>,
    access: Cache<(ForgeId, u64), BTreeSet<RepoRef>>,
}

impl<F: Accounts> ForgeAuth<F> {
    /// Reads the session key and the OAuth client secrets the configuration names.
    ///
    /// # Errors
    ///
    /// A public URL [`Site::new`] refuses, a session key file that cannot be read or is too
    /// short, a client secret file that cannot be read.
    pub fn new(
        forge_api: Arc<F>,
        config: &OperatorConfig,
        public_url: &str,
        allowed_origins: &BTreeSet<String>,
        session_key_file: Option<&std::path::Path>,
    ) -> Result<Self, SiteError> {
        let keys = match session_key_file {
            Some(path) => {
                let master = std::fs::read(path).map_err(|source| SiteError::SessionKeyFile {
                    path: path.to_owned(),
                    source,
                })?;
                Keys::derive(&master).map_err(|source| SiteError::SessionKey {
                    path: path.to_owned(),
                    source,
                })?
            }
            None => Keys::random().map_err(SiteError::RandomKey)?,
        };
        let mut clients = BTreeMap::new();
        for (forge, client) in &config.ui.oauth {
            let secret = std::fs::read_to_string(&client.client_secret_file).map_err(|source| {
                SiteError::ClientSecret {
                    forge: forge.clone(),
                    path: client.client_secret_file.clone(),
                    source,
                }
            })?;
            clients.insert(
                forge.clone(),
                Client {
                    id: client.client_id.clone(),
                    secret: Secret::new(secret.trim()),
                },
            );
        }
        let mut repositories: BTreeMap<ForgeId, Vec<RepoRef>> = BTreeMap::new();
        for repo in config
            .projects
            .iter()
            .flat_map(|p| &p.repositories)
            .map(domain::config::RepositoryConfig::repo)
        {
            repositories
                .entry(repo.forge.clone())
                .or_default()
                .push(repo);
        }
        let site = Site::new(
            public_url,
            allowed_origins,
            clients.keys().cloned().collect(),
        )?;
        Ok(Self {
            forge_api,
            site: Arc::new(site),
            keys,
            clients,
            forges: config.forges.keys().cloned().collect(),
            repositories,
            tokens: Cache::new(CACHE_LIFETIME),
            token_access: Cache::new(CACHE_LIFETIME),
            access: Cache::new(CACHE_LIFETIME),
        })
    }

    #[must_use]
    pub fn site(&self) -> Arc<Site> {
        Arc::clone(&self.site)
    }

    /// Who the request proves to be, from its session cookie and its forge token, and what
    /// they may read.
    ///
    /// # Errors
    ///
    /// [`ApiError::Unauthenticated`] for a forge token that proves nothing,
    /// [`ApiError::Forge`] when its forge cannot tell.
    pub async fn caller(&self, headers: &HeaderMap, now: Timestamp) -> Result<Caller, ApiError> {
        let (session_id, session) = session(headers, &self.keys, &self.site, now).unzip();
        let session: BTreeMap<_, _> = session
            .unwrap_or_default()
            .into_iter()
            .filter(|(forge, _)| self.forges.contains(forge))
            .collect();
        let until = session
            .values()
            .filter_map(|i| Timestamp::from_second(i.until).ok())
            .fold(now + CACHE_LIFETIME, Timestamp::min);
        let mut identities: BTreeMap<ForgeId, ForgeAccount> = session
            .into_iter()
            .map(|(forge, i)| {
                let account = ForgeAccount {
                    forge: forge.clone(),
                    id: i.id,
                    login: i.login,
                };
                (forge, account)
            })
            .collect();
        let bearer = self.bearer(headers, now).await?;
        if let Some(bearer) = &bearer {
            identities.insert(bearer.account.forge.clone(), bearer.account.clone());
        }
        let mut readable = BTreeSet::new();
        for account in identities.values() {
            let mut reads = self.readable(account, now).await;
            if let Some(bearer) = bearer.as_ref().filter(|b| b.account.forge == account.forge) {
                let token_reads = self.token_readable(bearer, now).await;
                reads.retain(|r| token_reads.contains(r));
            }
            readable.extend(reads);
        }
        let viewer = Viewer::only(
            identities.keys().cloned().collect(),
            readable,
            self.site.logins.clone(),
        )
        .until(until);
        Ok(Caller {
            identities: identities.into_values().collect(),
            viewer,
            session: session_id,
        })
    }

    /// The account of the `Authorization: Bearer` token on the forge `Fournil-Forge` names,
    /// `None` without an `Authorization` header.
    async fn bearer(
        &self,
        headers: &HeaderMap,
        now: Timestamp,
    ) -> Result<Option<Bearer>, ApiError> {
        let Some(authorization) = headers.get(AUTHORIZATION) else {
            return Ok(None);
        };
        let token = authorization
            .to_str()
            .ok()
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token.trim())
            .filter(|token| !token.is_empty());
        let Some(token) = token else {
            debug!("refused an authorization that is not a bearer token");
            return Err(ApiError::Unauthenticated);
        };
        let forge = headers
            .get(FORGE_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(|v| ForgeId(v.to_owned()))
            .filter(|f| self.forges.contains(f));
        let Some(forge) = forge else {
            debug!("refused a bearer token without a configured forge");
            return Err(ApiError::Unauthenticated);
        };
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let token = Secret::new(token);
        let account = self
            .tokens
            .get_or_try((forge.clone(), digest), now, || {
                self.forge_api.identify(&forge, &token)
            })
            .await;
        match account {
            Ok(account) if account.forge == forge => {
                debug!(%forge, login = %account.login, "a forge token proved an identity");
                Ok(Some(Bearer {
                    account,
                    token,
                    digest,
                }))
            }
            Ok(_) | Err(PortError::Denied(_) | PortError::NotFound(_)) => {
                debug!(%forge, "the forge refused a bearer token");
                Err(ApiError::Unauthenticated)
            }
            Err(error) => {
                warn!(%forge, %error, "cannot ask the forge whose token it is");
                Err(ApiError::Forge)
            }
        }
    }

    /// The managed repositories `account` may read on its forge. When the forge cannot tell,
    /// none: the next request asks again.
    async fn readable(&self, account: &ForgeAccount, now: Timestamp) -> BTreeSet<RepoRef> {
        let managed = self
            .repositories
            .get(&account.forge)
            .map_or(&[][..], Vec::as_slice);
        if managed.is_empty() {
            return BTreeSet::new();
        }
        let key = (account.forge.clone(), account.id);
        let readable = self
            .access
            .get_or_try(key, now, || async {
                let readable = self.forge_api.readable(account, managed).await?;
                Ok::<_, PortError>(
                    readable
                        .into_iter()
                        .filter(|r| managed.contains(r))
                        .collect(),
                )
            })
            .await;
        readable.unwrap_or_else(|error| {
            warn!(
                forge = %account.forge,
                login = %account.login,
                %error,
                "cannot read an account's access, showing nothing of its forge"
            );
            BTreeSet::new()
        })
    }

    /// The managed repositories of its forge the bearer's token itself may read, asked with
    /// that token: a token another application holds for the same account reads no more than
    /// that application was granted. When the forge cannot tell, none: the next request asks
    /// again.
    async fn token_readable(&self, bearer: &Bearer, now: Timestamp) -> BTreeSet<RepoRef> {
        let forge = &bearer.account.forge;
        let managed = self.repositories.get(forge).map_or(&[][..], Vec::as_slice);
        if managed.is_empty() {
            return BTreeSet::new();
        }
        let readable = self
            .token_access
            .get_or_try((forge.clone(), bearer.digest), now, || async {
                let readable = self
                    .forge_api
                    .readable_with(forge, &bearer.token, managed)
                    .await?;
                Ok::<_, PortError>(
                    readable
                        .into_iter()
                        .filter(|r| managed.contains(r))
                        .collect(),
                )
            })
            .await;
        readable.unwrap_or_else(|error| {
            warn!(%forge, %error, "cannot read what a token may read, showing nothing of its forge");
            BTreeSet::new()
        })
    }

    fn client(&self, forge: &ForgeId) -> Result<&Client, ApiError> {
        self.clients
            .get(forge)
            .ok_or_else(|| ApiError::NotFound(format!("forge {forge}")))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginQuery {
    /// A path of the UI to come back to, never another origin.
    return_to: Option<String>,
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

fn redirect(to: &str, headers: HeaderMap) -> Response {
    let mut response = (StatusCode::SEE_OTHER, headers).into_response();
    if let Ok(location) = HeaderValue::from_str(to) {
        response.headers_mut().insert(LOCATION, location);
    }
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Redirects to the forge's authorization page, the login's `state` and PKCE verifier kept in
/// a signed cookie of the browser.
async fn log_in<F: Accounts>(
    State(auth): State<Arc<ForgeAuth<F>>>,
    Path(forge): Path<String>,
    Query(query): Query<LoginQuery>,
) -> Result<Response, ApiError> {
    let forge = ForgeId(forge);
    let client = auth.client(&forge)?;
    let return_to = return_path(query.return_to.as_deref())?;
    let state = cookie::random_token(32);
    let verifier = cookie::random_token(32);
    let url = auth
        .forge_api
        .authorization_url(
            &forge,
            &AuthorizationRequest {
                client_id: client.id.clone(),
                redirect_uri: auth.site.callback_url(&forge),
                state: state.clone(),
                code_challenge: challenge(&verifier),
            },
        )
        .map_err(|error| {
            warn!(%forge, %error, "cannot build the forge's authorization page");
            ApiError::Forge
        })?;
    let login = LoginCookie {
        forge: forge.0.clone(),
        state,
        verifier,
        return_to,
        until: (Timestamp::now() + LOGIN_LIFETIME).as_second(),
    };
    let mut headers = HeaderMap::new();
    cookie::set(
        &mut headers,
        auth.site.login_scope(),
        &cookie::seal(&auth.keys.login, &login),
        LOGIN_LIFETIME.as_secs(),
    );
    info!(%forge, "login started");
    Ok(redirect(&url, headers))
}

/// Where the forge sends the browser back: checks the `state`, trades the code with the PKCE
/// verifier, reads whose token it is and drops the token, adds the identity to the session
/// cookie, then redirects to `returnTo`. The login cookie goes, whatever the outcome.
async fn callback<F: Accounts>(
    State(auth): State<Arc<ForgeAuth<F>>>,
    Path(forge): Path<String>,
    Query(query): Query<CallbackQuery>,
    headers: HeaderMap,
) -> Response {
    let forge = ForgeId(forge);
    let mut response = match complete(&auth, &forge, query, &headers).await {
        Ok((account, return_to)) => {
            let now = Timestamp::now();
            let (id, mut identities) = session(&headers, &auth.keys, &auth.site, now).map_or_else(
                || (cookie::random_token(32), BTreeMap::new()),
                |(s, i)| (s.id, i),
            );
            identities.insert(
                forge.clone(),
                SessionIdentity {
                    forge: forge.0.clone(),
                    id: account.id,
                    login: account.login.clone(),
                    until: (now + SESSION_LIFETIME).as_second(),
                },
            );
            let max_age = identities
                .values()
                .map(|i| i.until - now.as_second())
                .max()
                .unwrap_or_default();
            let session = SessionCookie {
                id,
                identities: identities.into_values().collect(),
            };
            let mut set = HeaderMap::new();
            cookie::set(
                &mut set,
                auth.site.session_scope(),
                &cookie::seal(&auth.keys.session, &session),
                max_age,
            );
            info!(%forge, login = %account.login, "logged in");
            redirect(&auth.site.page(&return_to), set)
        }
        Err(error) => error.into_response(),
    };
    cookie::clear(response.headers_mut(), auth.site.login_scope());
    response
}

const START_AGAIN: &str = "the login expired or did not start in this browser: start again";

async fn complete<F: Accounts>(
    auth: &ForgeAuth<F>,
    forge: &ForgeId,
    query: CallbackQuery,
    headers: &HeaderMap,
) -> Result<(ForgeAccount, String), ApiError> {
    let client = auth.client(forge)?;
    let now = Timestamp::now().as_second();
    let login = cookie::values(headers, auth.site.login_scope().name)
        .filter_map(|value| cookie::open::<LoginCookie>(&auth.keys.login, value))
        .find(|l| l.forge == forge.0 && l.until > now);
    let Some(login) = login else {
        info!(%forge, "login refused: it expired or did not start in this browser");
        return Err(ApiError::BadRequest(START_AGAIN.into()));
    };
    if let Some(error) = query.error {
        info!(%forge, error, "the forge did not authorize the login");
        return Err(ApiError::BadRequest(
            "the forge did not authorize the login".into(),
        ));
    }
    if !query
        .state
        .as_deref()
        .is_some_and(|s| same(s, &login.state))
    {
        info!(%forge, "login refused: its state does not match");
        return Err(ApiError::BadRequest(START_AGAIN.into()));
    }
    let Some(code) = query.code else {
        return Err(ApiError::BadRequest("the forge sent no code".into()));
    };
    let grant = AuthorizationGrant {
        client_id: client.id.clone(),
        client_secret: client.secret.clone(),
        code: Secret::new(code),
        redirect_uri: auth.site.callback_url(forge),
        code_verifier: Secret::new(login.verifier),
    };
    let token = auth
        .forge_api
        .redeem(forge, &grant)
        .await
        .map_err(|error| {
            warn!(%forge, %error, "the forge did not trade the login's code");
            match error {
                PortError::Denied(_) => ApiError::BadRequest("the forge refused the login".into()),
                _ => ApiError::Forge,
            }
        })?;
    let account = auth.forge_api.identify(forge, &token).await;
    drop(token);
    let account = account.map_err(|error| {
        warn!(%forge, %error, "cannot read whose token the login gave");
        ApiError::Forge
    })?;
    if account.forge != *forge {
        return Err(ApiError::Forge);
    }
    Ok((account, login.return_to))
}

pub fn routes<F: Accounts + 'static>(auth: Arc<ForgeAuth<F>>) -> Router {
    Router::new()
        .route("/auth/{forgeId}/login", get(log_in::<F>))
        .route("/auth/{forgeId}/callback", get(callback::<F>))
        .with_state(auth)
}

#[cfg(test)]
mod tests;
