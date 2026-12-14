//! Who is asking: the browser's login on each forge (OAuth with `state` and PKCE), the session
//! cookie it leaves, the API tokens a session signs for scripts, and what each identity may
//! read. The login flow redirects instead of answering JSON, so it stays out of the API's
//! reference.

pub mod cache;
pub mod cookie;
pub mod token;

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
use domain::ports::forge::{
    Accounts, AuthorizationGrant, AuthorizationRequest, ForgeAccount, Repositories,
};
use domain::repo::{ForgeId, RepoPattern, RepoRef};
use domain::secret::Secret;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use tracing::{debug, info, warn};
use url::Url;

use self::cache::{Cache, Miss};
use self::cookie::{Keys, Scope};
use self::token::{Refused, Tokens};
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

/// How long a login lasts before the person logs in again.
const SESSION_LIFETIME: SignedDuration = SignedDuration::from_hours(8);
/// How long the forge's authorization page may take.
const LOGIN_LIFETIME: SignedDuration = SignedDuration::from_mins(10);
/// How long a forge's answer about an account's access holds: a person removed
/// from a repository stops seeing it within this delay.
const CACHE_LIFETIME: SignedDuration = SignedDuration::from_mins(5);
/// How long a forge that failed to answer is not asked again: what it would have told stays
/// hidden meanwhile.
const FAILURE_LIFETIME: SignedDuration = SignedDuration::from_secs(30);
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
    /// Absent without `--session-key-file`: a key drawn at start-up would void every token at
    /// the next restart.
    tokens: Option<Tokens>,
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
        tokens: Option<Tokens>,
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
            tokens,
        })
    }

    /// What signs API tokens, `None` when the UI creates none.
    #[must_use]
    pub fn tokens(&self) -> Option<&Tokens> {
        self.tokens.as_ref()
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

    /// Whether a request comes from a page of the UI itself: its `Origin` is exactly the public
    /// URL's, or without one, its `Sec-Fetch-Site` is `same-origin`. Stricter than
    /// [`Site::same_site`], for what an allowed origin's page must not get, such as a token.
    #[must_use]
    pub fn same_origin(&self, headers: &HeaderMap) -> bool {
        if let Some(origin) = headers.get(ORIGIN) {
            return origin.as_bytes() == self.public_url.origin().ascii_serialization().as_bytes();
        }
        headers.get("sec-fetch-site").map(HeaderValue::as_bytes) == Some(b"same-origin")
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

/// The API token of the request's `Authorization` header: a `Bearer`, any case, starting with
/// [`token::PREFIX`]. Any other credential, such as a reverse proxy's own bearer token or its
/// `Basic`, is not fournil's to read, and leaves the request to its cookie.
#[must_use]
pub fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers.get(AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && token.starts_with(token::PREFIX)).then_some(token)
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

/// What the gate asks a forge, with fournil's own credentials but for the token a person's
/// login trades: who people are, what they may read, and which repositories a project's
/// context names.
pub trait AccessForge: Accounts + Repositories {}

impl<T: Accounts + Repositories> AccessForge for T {}

/// The `--auth forge` gate: the login flow, the session cookie, and what each identity may
/// read, asked of `F` with fournil's own credentials and cached a few minutes.
pub struct ForgeAuth<F> {
    forge_api: Arc<F>,
    site: Arc<Site>,
    keys: Keys,
    clients: BTreeMap<ForgeId, Client>,
    forges: BTreeSet<ForgeId>,
    /// The managed repositories of each forge: all a person may be shown.
    repositories: BTreeMap<ForgeId, Vec<RepoRef>>,
    /// The patterns of the projects' context on each forge: what their agents read besides.
    context: BTreeMap<ForgeId, Vec<RepoPattern>>,
    /// What the runs of each forge's projects read, under the names the forge gives them.
    mirrored: Cache<ForgeId, Vec<RepoRef>>,
    access: Cache<(ForgeId, u64), BTreeSet<RepoRef>>,
}

impl<F: AccessForge> ForgeAuth<F> {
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
        let mut context: BTreeMap<ForgeId, Vec<RepoPattern>> = BTreeMap::new();
        for pattern in config.projects.iter().flat_map(|p| &p.context) {
            context
                .entry(pattern.forge.clone())
                .or_default()
                .push(pattern.clone());
        }
        let tokens = if session_key_file.is_some() {
            Some(Tokens::new(
                keys.token.clone(),
                config.ui.revoked_tokens.clone(),
            ))
        } else {
            info!("API tokens are off: they need --session-key-file");
            None
        };
        let site = Site::new(
            public_url,
            allowed_origins,
            clients.keys().cloned().collect(),
            tokens,
        )?;
        Ok(Self {
            forge_api,
            site: Arc::new(site),
            keys,
            clients,
            forges: config.forges.keys().cloned().collect(),
            repositories,
            context,
            mirrored: Cache::new(CACHE_LIFETIME, FAILURE_LIFETIME),
            access: Cache::new(CACHE_LIFETIME, FAILURE_LIFETIME),
        })
    }

    #[must_use]
    pub fn site(&self) -> Arc<Site> {
        Arc::clone(&self.site)
    }

    /// Who the request proves to be, and what they may read: from its API token when it
    /// carries one as `Authorization: Bearer fournil_…`, whatever its cookie says, else from
    /// its session cookie.
    pub async fn caller(&self, headers: &HeaderMap, now: Timestamp) -> Caller {
        if let Some(token) = bearer_token(headers) {
            let Some((token, identities, expires)) = self.bearer(token, now) else {
                return self.caller_of(BTreeMap::new(), now, now, None, None).await;
            };
            return self
                .caller_of(identities, expires, now, None, Some(token))
                .await;
        }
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
        let identities: BTreeMap<ForgeId, ForgeAccount> = session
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
        self.caller_of(identities, until, now, session_id, None)
            .await
    }

    /// The identities of a bearer API token on the forges still configured, its id and when it
    /// expires; `None` for any token that proves nothing, or with no such identity left. Asks
    /// no forge: a flood of bad tokens costs them nothing.
    fn bearer(
        &self,
        token: &str,
        now: Timestamp,
    ) -> Option<(uuid::Uuid, BTreeMap<ForgeId, ForgeAccount>, Timestamp)> {
        let Some(tokens) = &self.site.tokens else {
            debug!("refused an API token: this UI creates none");
            return None;
        };
        let verified = match tokens.verify(token, now) {
            Ok(verified) => verified,
            Err(Refused::Revoked(id)) => {
                debug!(token_id = %id, "refused a revoked API token");
                return None;
            }
            Err(refused) => {
                debug!(?refused, "refused an API token");
                return None;
            }
        };
        let identities: BTreeMap<ForgeId, ForgeAccount> = verified
            .identities
            .into_iter()
            .filter(|(forge, _)| self.forges.contains(forge))
            .map(|(forge, id)| {
                let account = ForgeAccount {
                    forge: forge.clone(),
                    id,
                    login: String::new(),
                };
                (forge, account)
            })
            .collect();
        if identities.is_empty() {
            debug!(token_id = %verified.id, "refused an API token with no identity on a configured forge");
            return None;
        }
        debug!(token_id = %verified.id, "authenticated an API token");
        Some((verified.id, identities, verified.expires))
    }

    /// The caller of `identities`, valid until `until` at the latest, with what they may read.
    async fn caller_of(
        &self,
        identities: BTreeMap<ForgeId, ForgeAccount>,
        until: Timestamp,
        now: Timestamp,
        session: Option<SessionId>,
        token: Option<uuid::Uuid>,
    ) -> Caller {
        let mut until = until.min(now + CACHE_LIFETIME);
        let mut readable = BTreeSet::new();
        for account in identities.values() {
            let (reads, expires) = self.readable(account, now).await;
            readable.extend(reads);
            until = until.min(expires);
        }
        let viewer = Viewer::only(
            identities.keys().cloned().collect(),
            readable,
            self.site.logins.clone(),
        )
        .until(until);
        Caller {
            identities: identities.into_values().collect(),
            viewer,
            session,
            token,
        }
    }

    /// The managed and context repositories `account` may read on its forge, under the
    /// configuration's names and the forge's own, and when that answer expires. When the forge cannot tell, none, and it is not asked again for a while.
    async fn readable(
        &self,
        account: &ForgeAccount,
        now: Timestamp,
    ) -> (BTreeSet<RepoRef>, Timestamp) {
        let managed = self
            .repositories
            .get(&account.forge)
            .map_or(&[][..], Vec::as_slice);
        if managed.is_empty() && !self.context.contains_key(&account.forge) {
            return (BTreeSet::new(), now + CACHE_LIFETIME);
        }
        let key = (account.forge.clone(), account.id);
        let readable = self
            .access
            .get_or_try(key, now, || async {
                let mut asked: BTreeSet<RepoRef> = managed.iter().cloned().collect();
                asked.extend(self.mirrored(&account.forge, managed, now).await?);
                let asked: Vec<RepoRef> = asked.into_iter().collect();
                let readable = self.forge_api.readable(account, &asked).await?;
                Ok::<_, PortError>(readable.into_iter().filter(|r| asked.contains(r)).collect())
            })
            .await;
        readable.unwrap_or_else(|miss| match miss {
            Miss::Failed(error) => {
                warn!(
                    forge = %account.forge,
                    account = account.id,
                    %error,
                    "cannot read an account's access, showing nothing of its forge"
                );
                (BTreeSet::new(), now + FAILURE_LIFETIME)
            }
            Miss::Recently { until } => {
                debug!(forge = %account.forge, account = account.id, "the forge failed moments ago, showing nothing of it");
                (BTreeSet::new(), until)
            }
        })
    }

    /// The repositories a run of a project on `forge` reads, `managed` and the context, as
    /// the run's manifest names them: resolved as a run resolves them, with fournil's
    /// credential, under the forge's canonical names. A repository the forge no longer has
    /// is left out.
    async fn mirrored(
        &self,
        forge: &ForgeId,
        managed: &[RepoRef],
        now: Timestamp,
    ) -> Result<Vec<RepoRef>, PortError> {
        let patterns = self.context.get(forge).map_or(&[][..], Vec::as_slice);
        let canonical = async |repo: &RepoRef| match self.forge_api.repository(repo).await {
            Ok(info) => Ok(Some(info.repo)),
            Err(PortError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        };
        let (repositories, _) = self
            .mirrored
            .get_or_try(forge.clone(), now, || async {
                let mut repositories = BTreeSet::new();
                for repo in managed {
                    repositories.extend(canonical(repo).await?);
                }
                for pattern in patterns {
                    let namespace = pattern
                        .path
                        .strip_suffix("/**")
                        .or_else(|| pattern.path.strip_suffix("/*"));
                    let Some(namespace) = namespace else {
                        let repo = RepoRef {
                            forge: forge.clone(),
                            path: pattern.path.clone(),
                        };
                        repositories.extend(canonical(&repo).await?);
                        continue;
                    };
                    for info in self.forge_api.repositories(forge, namespace).await? {
                        if pattern.matches(&info.repo) {
                            repositories.insert(info.repo);
                        }
                    }
                }
                Ok::<_, PortError>(repositories.into_iter().collect())
            })
            .await
            .map_err(|miss| match miss {
                Miss::Failed(error) => error,
                Miss::Recently { .. } => {
                    PortError::Transient("naming the mirrors failed moments ago".into())
                }
            })?;
        Ok(repositories)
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
async fn log_in<F: AccessForge>(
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
async fn callback<F: AccessForge>(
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

async fn complete<F: AccessForge>(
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

pub fn routes<F: AccessForge + 'static>(auth: Arc<ForgeAuth<F>>) -> Router {
    Router::new()
        .route("/auth/{forgeId}/login", get(log_in::<F>))
        .route("/auth/{forgeId}/callback", get(callback::<F>))
        .with_state(auth)
}

#[cfg(test)]
mod tests;
