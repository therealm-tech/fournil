//! Who is asking: the accounts of the database, signed in with their email and password or
//! through a login provider (OAuth with `state` and PKCE), the session cookie that follows,
//! and the API tokens their owners create. The provider flow redirects instead of answering
//! JSON, so it stays out of the API's reference.

pub mod cookie;
pub mod limiter;
pub mod oauth;
pub mod password;
pub mod token;

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, LOCATION, ORIGIN};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use domain::config::AuthConfig;
use domain::secret::Secret;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use store_postgres::accounts::{Accounts, CreateError, Digest, StoreError, User};
use store_postgres::limits::CountError;
use store_postgres::workspaces::{JoinError, Membership};
use subtle::ConstantTimeEq as _;
use tracing::{debug, info, warn};
use url::Url;
use uuid::Uuid;

use self::cookie::{Keys, Scope};
use self::oauth::{ProviderAccount, Providers};
use self::password::{Hasher, Verdict};
use crate::access::Caller;
use crate::error::ApiError;

/// The session cookie's name when the public URL is `http`.
pub const SESSION_COOKIE: &str = "fournil_session";
/// The session cookie's name when the public URL is `https`: the `__Host-` prefix makes the
/// browser refuse it unless it is `Secure`, for `Path=/` and with no `Domain`, so a sibling
/// subdomain cannot set one of its own over it.
pub const SECURE_SESSION_COOKIE: &str = "__Host-fournil_session";
const LOGIN_COOKIE: &str = "fournil_login";
const SECURE_LOGIN_COOKIE: &str = "__Host-fournil_login";

/// How long a session lasts before its person signs in again.
const SESSION_LIFETIME: SignedDuration = SignedDuration::from_hours(8);
/// How long the provider's authorization page may take.
const LOGIN_LIFETIME: SignedDuration = SignedDuration::from_mins(10);
/// How long an update stream serves its caller before they are checked again: a session
/// dropped meanwhile stops reading within this delay.
pub const RECHECK: SignedDuration = SignedDuration::from_mins(5);
/// How long an invitation or a reset link works.
pub const LINK_LIFETIME: SignedDuration = SignedDuration::from_hours(7 * 24);
/// The longest `returnTo` taken.
const RETURN_TO_LIMIT: usize = 2048;
/// The signed session cookies of one request looked up, each a read of the database: a browser
/// sends one, and a request may repeat a revoked one hundreds of times.
const SESSIONS_READ: usize = 3;

/// Where the UI is served, and which pages may call it.
#[derive(Debug)]
pub struct Site {
    public_url: Url,
    secure: bool,
    /// The public URL's origin and those of `--allowed-origin`.
    origins: BTreeSet<String>,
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
    #[error(transparent)]
    Providers(#[from] oauth::OAuthError),
    #[error("`auth.super_admin` is missing: the UI needs an account to start from")]
    NoSuperAdmin,
    #[error("cannot read the super admin's password from {path}")]
    SuperAdminPasswordFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the super admin's password in {path} is unusable")]
    SuperAdminPassword {
        path: PathBuf,
        #[source]
        source: password::Weak,
    },
    #[error("cannot write the super admin to the database")]
    Store(#[from] StoreError),
}

impl Site {
    /// # Errors
    ///
    /// A public URL that is not a plain `http` or `https` URL.
    pub fn new(public_url: &str, allowed_origins: &BTreeSet<String>) -> Result<Self, SiteError> {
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
        })
    }

    /// The public URL with `segments` appended to its path.
    fn url(&self, segments: &[&str]) -> String {
        let mut url = self.public_url.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(segments);
        }
        url.into()
    }

    /// Where a browser starts signing in with `provider`.
    #[must_use]
    pub fn login_url(&self, provider: &str) -> String {
        self.url(&["auth", provider, "login"])
    }

    fn callback_url(&self, provider: &str) -> String {
        self.url(&["auth", provider, "callback"])
    }

    /// `path`, a path of the UI, under the public URL.
    #[must_use]
    pub fn page(&self, path: &str) -> String {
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
    /// [`Site::same_site`], for what an allowed origin's page must not do, such as signing in
    /// or getting a credential.
    #[must_use]
    pub fn same_origin(&self, headers: &HeaderMap) -> bool {
        if let Some(origin) = headers.get(ORIGIN) {
            return origin.as_bytes() == self.public_url.origin().ascii_serialization().as_bytes();
        }
        headers.get("sec-fetch-site").map(HeaderValue::as_bytes) == Some(b"same-origin")
    }

    /// Whether a request that changes something comes from the UI or an allowed origin: its
    /// `Origin` when the browser sent one, else its `Sec-Fetch-Site`. A client sending neither
    /// is no browser, and no other site can make it send a cookie.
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

/// The session a request's cookie carries, and when it expires.
#[derive(Debug, Clone)]
pub struct SessionId {
    id: String,
    until: Timestamp,
}

/// The session cookie: whose it is, and the account's `session_epoch` when it was made. A
/// reset, a password change or a deactivation raises the account's epoch, and every cookie
/// made before stops proving anything.
#[derive(Debug, Serialize, Deserialize)]
struct SessionCookie {
    /// Random, so that logging out revokes this session and no other.
    id: String,
    user: Uuid,
    epoch: i64,
    until: i64,
}

/// The login in progress, bound to the browser that started it.
#[derive(Serialize, Deserialize)]
struct LoginCookie {
    provider: String,
    state: String,
    verifier: String,
    return_to: String,
    /// The account the identity is linked to, when the login links one rather than signing
    /// in.
    link: Option<Uuid>,
    /// The member invitation the person joins with once signed in.
    invitation: Option<Digest>,
    until: i64,
}

/// What the instance's settings give the UI to prove who people are.
#[derive(Debug)]
pub struct Settings<'a> {
    pub public_url: &'a str,
    pub allowed_origins: &'a BTreeSet<String>,
    pub session_key_file: Option<&'a std::path::Path>,
    /// The header a reverse proxy writes the client's address in; without it, the address
    /// the connection comes from.
    pub client_ip_header: Option<HeaderName>,
    /// Refuses every provider URL but `https://`: off in tests only.
    pub https_only: bool,
}

/// Why signing in with a password failed. The caller learns only that it did.
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    #[error("wrong email or password")]
    Wrong,
    #[error("too many failed logins")]
    Wait(SignedDuration),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The accounts, their sessions and the login providers.
pub struct Auth {
    site: Site,
    keys: Keys,
    accounts: Accounts,
    providers: Providers,
    limiter: limiter::Limiter,
    checks: limiter::ProviderChecks,
    creations: limiter::TicketCreations,
    config: AuthConfig,
    hasher: Hasher,
    /// Bounds the Argon2 work under way, each taking its own memory: a flood of logins then
    /// waits its turn instead of exhausting the host.
    hashing: tokio::sync::Semaphore,
    client_ip_header: Option<HeaderName>,
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Auth")
            .field("site", &self.site)
            .field("providers", &self.providers)
            .finish_non_exhaustive()
    }
}

impl Auth {
    /// Reads the session key and the providers' client secrets.
    ///
    /// # Errors
    ///
    /// A public URL [`Site::new`] refuses, a session key file that cannot be read or is too
    /// short, a client secret file that cannot be read.
    pub fn new(
        settings: &Settings<'_>,
        config: &AuthConfig,
        accounts: Accounts,
        hasher: Hasher,
    ) -> Result<Self, SiteError> {
        let keys = match settings.session_key_file {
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
        Ok(Self {
            site: Site::new(settings.public_url, settings.allowed_origins)?,
            keys,
            limiter: limiter::Limiter::new(accounts.limits()),
            checks: limiter::ProviderChecks::new(accounts.limits()),
            creations: limiter::TicketCreations::new(accounts.limits()),
            accounts,
            providers: Providers::new(&config.login_providers, settings.https_only)?,
            config: config.clone(),
            hasher,
            hashing: tokio::sync::Semaphore::new(
                std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
            ),
            client_ip_header: settings.client_ip_header.clone(),
        })
    }

    #[must_use]
    pub fn site(&self) -> &Site {
        &self.site
    }

    #[must_use]
    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    #[must_use]
    pub fn checks(&self) -> &limiter::ProviderChecks {
        &self.checks
    }

    #[must_use]
    pub fn creations(&self) -> &limiter::TicketCreations {
        &self.creations
    }

    #[must_use]
    pub fn providers(&self) -> &Providers {
        &self.providers
    }

    /// Writes the configuration's super admin to the database: its email, its role, and the
    /// password of its file, which replaces any other and then drops its sessions.
    ///
    /// # Errors
    ///
    /// No super admin configured, a password file that cannot be read or holds a password
    /// too short, or the database's.
    pub async fn upsert_super_admin(&self) -> Result<User, SiteError> {
        let admin = self
            .config
            .super_admin
            .as_ref()
            .ok_or(SiteError::NoSuperAdmin)?;
        let text = std::fs::read_to_string(&admin.password_file).map_err(|source| {
            SiteError::SuperAdminPasswordFile {
                path: admin.password_file.clone(),
                source,
            }
        })?;
        let password = text.trim_end_matches(['\r', '\n']);
        password::check(password).map_err(|source| SiteError::SuperAdminPassword {
            path: admin.password_file.clone(),
            source,
        })?;
        let existing = self.accounts.user_by_email(&admin.email).await?;
        let current = match existing.and_then(|u| u.password_hash) {
            Some(stored) => matches!(
                self.verify(password, &stored).await,
                Verdict::Valid { rehash: false }
            ),
            None => false,
        };
        let hash = self.hash(password).await;
        let written = self
            .accounts
            .make_super_admin(&admin.email, &hash, !current)
            .await?;
        let user = written.user;
        if written.took_over {
            warn!(user = %user.id, "made an existing account the super admin: its identities, API tokens and reset links are gone");
        }
        info!(user = %user.id, password_replaced = !current, "super admin written");
        Ok(user)
    }

    /// Runs Argon2 work off the async runtime, once the semaphore lets it.
    async fn argon2<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Hasher) -> T + Send + 'static,
    ) -> Option<T> {
        let _permit = self.hashing.acquire().await.ok()?;
        let hasher = self.hasher.clone();
        tokio::task::spawn_blocking(move || work(&hasher))
            .await
            .ok()
    }

    /// `password`'s hash.
    pub async fn hash(&self, password: &str) -> String {
        let password = password.to_owned();
        self.argon2(move |hasher| hasher.hash(&password))
            .await
            .expect("hashing a password does not panic")
    }

    async fn verify(&self, password: &str, stored: &str) -> Verdict {
        let password = password.to_owned();
        let stored = stored.to_owned();
        self.argon2(move |hasher| hasher.verify(&password, &stored))
            .await
            .unwrap_or(Verdict::Invalid)
    }

    async fn verify_decoy(&self, password: &str) {
        let password = password.to_owned();
        self.argon2(move |hasher| hasher.verify_decoy(&password))
            .await;
    }

    /// Checks an email and a password, at most as often as the limiter lets the account and
    /// the address try. An email of no account, an account with no password or a
    /// deactivated one fail like a wrong password, and take as long. A hash made with
    /// other parameters than today's is replaced.
    ///
    /// # Errors
    ///
    /// [`LoginError::Wait`] while the limiter refuses, [`LoginError::Wrong`] for anything that
    /// proves nothing, or the database's.
    pub async fn log_in(
        &self,
        email: &str,
        password: &str,
        ip: Option<IpAddr>,
    ) -> Result<User, LoginError> {
        let attempt = self
            .limiter
            .attempt(email, ip)
            .await
            .map_err(|error| match error {
                CountError::Full(wait) => {
                    info!(?ip, "refused a login: too many failures");
                    LoginError::Wait(wait)
                }
                CountError::Store(error) => LoginError::Store(error),
            })?;
        let user = self.accounts.user_by_email(email).await?;
        let verdict = if let Some(stored) = user.as_ref().and_then(|u| u.password_hash.as_deref()) {
            self.verify(password, stored).await
        } else {
            self.verify_decoy(password).await;
            Verdict::Invalid
        };
        match (user, verdict) {
            (Some(user), Verdict::Valid { rehash }) if user.active => {
                self.limiter.succeed(attempt).await?;
                if rehash && let Some(old) = &user.password_hash {
                    let new = self.hash(password).await;
                    self.accounts.rehash_password(user.id, old, &new).await?;
                    debug!(user = %user.id, "rehashed a password made with other parameters");
                }
                info!(user = %user.id, "signed in with a password");
                Ok(user)
            }
            _ => {
                info!(?ip, "refused a login: wrong email or password");
                Err(LoginError::Wrong)
            }
        }
    }

    /// The client's address: the last entry of the configured header, which the reverse
    /// proxy in front appends, or the connection's when the request lacks it.
    #[must_use]
    pub fn client_ip(&self, headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<IpAddr> {
        self.client_ip_header
            .as_ref()
            .and_then(|name| {
                headers
                    .get_all(name)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .flat_map(|v| v.split(','))
                    .next_back()
            })
            .and_then(|v| {
                let v = v.trim();
                v.parse::<IpAddr>()
                    .ok()
                    .or_else(|| v.parse::<SocketAddr>().ok().map(|a| a.ip()))
            })
            .or_else(|| peer.map(|a| a.ip()))
    }

    /// Who the request proves to be: from its API token when it carries one as
    /// `Authorization: Bearer fournil_…`, whatever its cookie says, else from its session
    /// cookie, whose account must be active and on the epoch the cookie was made in.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn caller(
        &self,
        headers: &HeaderMap,
        now: Timestamp,
    ) -> Result<Option<Caller>, StoreError> {
        if let Some(token) = bearer_token(headers) {
            let Some(digest) = token::digest(token::PREFIX, token) else {
                debug!("refused a malformed API token");
                return Ok(None);
            };
            let Some(bearer) = self.accounts.authenticate_token(&digest, now).await? else {
                debug!(
                    "refused an API token: unknown, expired, revoked or of a deactivated account"
                );
                return Ok(None);
            };
            debug!(
                token_id = %bearer.token_id,
                user = %bearer.user.id,
                workspace = %bearer.workspace_id,
                "authenticated an API token"
            );
            return Ok(Some(Caller {
                user: bearer.user,
                session: None,
                until: bearer.expires_at.min(now + RECHECK),
                workspace: Some(bearer.workspace_id),
                creates_tickets: bearer.creates_tickets,
            }));
        }
        let sessions = cookie::values(headers, self.site.session_scope().name)
            .filter_map(|value| cookie::open::<SessionCookie>(&self.keys.session, value))
            .filter(|s| s.until > now.as_second())
            .take(SESSIONS_READ);
        for session in sessions {
            let user = self
                .accounts
                .session_user(session.user, session.epoch, &session.id)
                .await?;
            let Some(user) = user else {
                debug!(user = %session.user, "refused a session: logged out of, or its account is gone, deactivated or on another epoch");
                continue;
            };
            let until = Timestamp::from_second(session.until).unwrap_or(now);
            return Ok(Some(Caller {
                user,
                session: Some(SessionId {
                    id: session.id,
                    until,
                }),
                until: until.min(now + RECHECK),
                workspace: None,
                creates_tickets: true,
            }));
        }
        Ok(None)
    }

    /// Adds the cookie of a new session of `user` to `headers`.
    pub fn start_session(&self, headers: &mut HeaderMap, user: &User, now: Timestamp) {
        let session = SessionCookie {
            id: cookie::random_token(32),
            user: user.id,
            epoch: user.session_epoch,
            until: (now + SESSION_LIFETIME).as_second(),
        };
        cookie::set(
            headers,
            self.site.session_scope(),
            &cookie::seal(&self.keys.session, &session),
            SESSION_LIFETIME.as_secs(),
        );
    }

    /// Refuses the session from now on, wherever its cookie is still held.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn end_session(&self, session: &SessionId) -> Result<(), StoreError> {
        self.accounts
            .revoke_session(&session.id, session.until)
            .await?;
        debug!("revoked a session");
        Ok(())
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

/// `returnTo` when it is a path of the UI: one leading `/`, then visible ASCII with no
/// backslash, which browsers read as a slash. Anything else could send the browser to another
/// site once signed in.
fn return_path(value: Option<&str>) -> Option<String> {
    let Some(path) = value else {
        return Some("/".to_owned());
    };
    let valid = path.starts_with('/')
        && !path.starts_with("//")
        && path.len() <= RETURN_TO_LIMIT
        && path.bytes().all(|b| b.is_ascii_graphic() && b != b'\\');
    valid.then(|| path.to_owned())
}

/// The PKCE `S256` challenge of `verifier` (RFC 7636 §4.2).
fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn same(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

/// Why a provider login ends on the login page or the account page, as its `error` query
/// parameter names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginFailure {
    /// The login expired, did not start in this browser, or its `state` does not match.
    StartAgain,
    /// The provider refused, failed, or the person did not authorize fournil.
    Provider,
    /// The provider verified no email, so no account can be made from it.
    NoVerifiedEmail,
    /// The email is not on the instance's allowlist.
    NotAllowed,
    /// An account has the email already: its person signs in, then links the identity.
    EmailTaken,
    /// The identity is linked to another account.
    IdentityTaken,
    Deactivated,
    /// A link was asked without the session of the account it links to.
    SessionRequired,
    Unavailable,
}

impl LoginFailure {
    fn code(self) -> &'static str {
        match self {
            Self::StartAgain => "start-again",
            Self::Provider => "provider-failed",
            Self::NoVerifiedEmail => "no-verified-email",
            Self::NotAllowed => "not-allowed",
            Self::EmailTaken => "email-taken",
            Self::IdentityTaken => "identity-taken",
            Self::Deactivated => "deactivated",
            Self::SessionRequired => "session-required",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginForm {
    /// A path of the UI to come back to, never another origin.
    return_to: Option<String>,
    /// Links the identity to the signed-in account instead of signing in with it.
    #[serde(default)]
    link: bool,
    /// The secret of a member invitation link, to join its workspace once signed in.
    invitation: Option<String>,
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

/// Sends the browser back to the login page, or to the account page for a link, naming what
/// went wrong.
fn fail(auth: &Auth, linking: bool, failure: LoginFailure) -> Response {
    let page = if linking { "/account" } else { "/login" };
    redirect(
        &auth.site.page(&format!("{page}?error={}", failure.code())),
        HeaderMap::new(),
    )
}

/// Redirects to the provider's authorization page, the login's `state`, PKCE verifier and
/// invitation kept in a sealed cookie of the browser. A login starts only from a form of the
/// UI's own pages, so another site cannot sign a browser in to an account of its choosing; a
/// link, also only with the session of the account it links to.
async fn log_in(
    State(auth): State<Arc<Auth>>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let Some(provider) = auth.providers.get(&provider) else {
        return ApiError::NotFound(format!("login provider {provider}")).into_response();
    };
    if !auth.site.same_origin(&headers) {
        info!(provider = %provider.id, "refused a login started by another site");
        return fail(&auth, form.link, LoginFailure::StartAgain);
    }
    let Some(return_to) = return_path(form.return_to.as_deref()) else {
        return ApiError::BadRequest("`returnTo` must be a path of the UI".into()).into_response();
    };
    let invitation = match form.invitation.as_deref() {
        None => None,
        Some(_) if form.link => {
            return ApiError::BadRequest("a link joins no workspace".into()).into_response();
        }
        Some(secret) => match token::digest("", secret) {
            Some(digest) => Some(digest),
            None => return joined(&auth, Err(JoinError::InvalidLink), HeaderMap::new()),
        },
    };
    let link = if form.link {
        match auth.caller(&headers, Timestamp::now()).await {
            Ok(Some(caller)) if caller.session.is_some() => Some(caller.user.id),
            Ok(_) => {
                info!(provider = %provider.id, "refused a link without a session from the UI");
                return fail(&auth, true, LoginFailure::SessionRequired);
            }
            Err(error) => {
                warn!(%error, "cannot read the session of a link");
                return fail(&auth, true, LoginFailure::Unavailable);
            }
        }
    } else {
        None
    };
    let state = cookie::random_token(32);
    let verifier = cookie::random_token(32);
    let url = auth
        .providers
        .authorization_url(
            provider,
            &auth.site.callback_url(&provider.id),
            &state,
            &challenge(&verifier),
        )
        .await;
    let url = match url {
        Ok(url) => url,
        Err(error) => {
            warn!(provider = %provider.id, %error, "cannot build the provider's authorization page");
            return fail(&auth, link.is_some(), LoginFailure::Provider);
        }
    };
    let login = LoginCookie {
        provider: provider.id.clone(),
        state,
        verifier,
        return_to,
        link,
        invitation,
        until: (Timestamp::now() + LOGIN_LIFETIME).as_second(),
    };
    let mut headers = HeaderMap::new();
    cookie::set(
        &mut headers,
        auth.site.login_scope(),
        &cookie::seal(&auth.keys.login, &login),
        LOGIN_LIFETIME.as_secs(),
    );
    info!(provider = %provider.id, link = login.link.is_some(), "login started");
    redirect(&url, headers)
}

/// Where the provider sends the browser back: checks the `state`, trades the code with the
/// PKCE verifier and reads who signed in, then links the identity or signs in with it, an
/// account made for it when its verified email is allowed. The login cookie goes, whatever
/// the outcome.
async fn callback(
    State(auth): State<Arc<Auth>>,
    Path(provider): Path<String>,
    Query(query): Query<CallbackQuery>,
    headers: HeaderMap,
) -> Response {
    let now = Timestamp::now();
    let login = cookie::values(&headers, auth.site.login_scope().name)
        .filter_map(|value| cookie::open::<LoginCookie>(&auth.keys.login, value))
        .find(|l| l.provider == provider && l.until > now.as_second());
    let mut response = if let Some(login) = login {
        complete(&auth, login, query, &headers, now).await
    } else {
        info!(
            provider,
            "login refused: it expired or did not start in this browser"
        );
        fail(&auth, false, LoginFailure::StartAgain)
    };
    cookie::clear(response.headers_mut(), auth.site.login_scope());
    response
}

async fn complete(
    auth: &Auth,
    login: LoginCookie,
    query: CallbackQuery,
    headers: &HeaderMap,
    now: Timestamp,
) -> Response {
    let linking = login.link.is_some();
    let account = match identify(auth, &login, query).await {
        Ok(account) => account,
        Err(failure) => return fail(auth, linking, failure),
    };
    let outcome = match login.link {
        Some(user) => link(auth, &login.provider, user, &account, headers, now).await,
        None => sign_in(auth, &login.provider, &account).await,
    };
    match outcome {
        Ok(user) => {
            let mut set = HeaderMap::new();
            if !linking {
                auth.start_session(&mut set, &user, now);
            }
            match login.invitation {
                Some(digest) => {
                    let outcome = auth.accounts.workspaces().join(&digest, user.id, now).await;
                    joined(auth, outcome, set)
                }
                None => redirect(&auth.site.page(&login.return_to), set),
            }
        }
        Err(failure) => fail(auth, linking, failure),
    }
}

/// Opens the workspace a login joined, or the join page naming why it could not.
fn joined(auth: &Auth, outcome: Result<Membership, JoinError>, set: HeaderMap) -> Response {
    let page = match outcome {
        Ok(membership) | Err(JoinError::AlreadyMember(membership)) => {
            format!("/w/{}", membership.workspace.slug)
        }
        Err(JoinError::InvalidLink) => "/join?error=invalid-link".to_owned(),
        Err(JoinError::Store(error)) => {
            warn!(%error, "cannot join a workspace after a login");
            "/join?error=unavailable".to_owned()
        }
    };
    redirect(&auth.site.page(&page), set)
}

async fn identify(
    auth: &Auth,
    login: &LoginCookie,
    query: CallbackQuery,
) -> Result<ProviderAccount, LoginFailure> {
    let provider = auth
        .providers
        .get(&login.provider)
        .ok_or(LoginFailure::StartAgain)?;
    if let Some(error) = query.error {
        info!(provider = %provider.id, error, "the provider did not authorize the login");
        return Err(LoginFailure::Provider);
    }
    if !query
        .state
        .as_deref()
        .is_some_and(|s| same(s, &login.state))
    {
        info!(provider = %provider.id, "login refused: its state does not match");
        return Err(LoginFailure::StartAgain);
    }
    let code = query.code.ok_or(LoginFailure::Provider)?;
    auth.providers
        .identify(
            provider,
            &Secret::new(code),
            &auth.site.callback_url(&provider.id),
            &Secret::new(login.verifier.clone()),
        )
        .await
        .map_err(|error| {
            warn!(provider = %provider.id, %error, "cannot read who signed in");
            LoginFailure::Provider
        })
}

/// Links the identity to the account whose session started the login, if the request still
/// carries that session.
async fn link(
    auth: &Auth,
    provider: &str,
    user: Uuid,
    account: &ProviderAccount,
    headers: &HeaderMap,
    now: Timestamp,
) -> Result<User, LoginFailure> {
    let caller = auth
        .caller(headers, now)
        .await
        .map_err(|_| LoginFailure::Unavailable)?
        .filter(|c| c.user.id == user && c.session.is_some())
        .ok_or(LoginFailure::SessionRequired)?;
    match auth
        .accounts
        .link_identity(
            user,
            caller.user.session_epoch,
            provider,
            &account.subject,
            &account.handle,
        )
        .await
    {
        Ok(_) => {
            info!(%user, provider, "linked an identity");
            Ok(caller.user)
        }
        Err(CreateError::IdentityTaken) => {
            let owner = auth
                .accounts
                .identity(provider, &account.subject)
                .await
                .map_err(|_| LoginFailure::Unavailable)?;
            if owner.is_some_and(|i| i.user_id == user) {
                Ok(caller.user)
            } else {
                info!(%user, provider, "refused to link an identity linked to another account");
                Err(LoginFailure::IdentityTaken)
            }
        }
        Err(CreateError::AccountChanged) => {
            info!(%user, provider, "refused a link: the account changed while it went on");
            Err(LoginFailure::SessionRequired)
        }
        Err(error) => {
            warn!(%error, "cannot link an identity");
            Err(LoginFailure::Unavailable)
        }
    }
}

/// The account the identity signs in to, made for it when no account has it yet and its
/// email, verified by the provider, is on the allowlist.
async fn sign_in(
    auth: &Auth,
    provider: &str,
    account: &ProviderAccount,
) -> Result<User, LoginFailure> {
    let unavailable = |error: StoreError| {
        warn!(%error, "cannot read the accounts");
        LoginFailure::Unavailable
    };
    if let Some(identity) = auth
        .accounts
        .identity(provider, &account.subject)
        .await
        .map_err(unavailable)?
    {
        let user = auth
            .accounts
            .user(identity.user_id)
            .await
            .map_err(unavailable)?
            .filter(|u| u.active)
            .ok_or(LoginFailure::Deactivated)?;
        if identity.handle != account.handle {
            auth.accounts
                .rename_identity(identity.id, &account.handle)
                .await
                .map_err(unavailable)?;
        }
        info!(user = %user.id, provider, "signed in with a provider");
        return Ok(user);
    }
    let email = account
        .verified_email
        .as_deref()
        .ok_or(LoginFailure::NoVerifiedEmail)?;
    if !auth.config.allows(email) {
        info!(provider, "refused a sign-up: its email is not allowed");
        return Err(LoginFailure::NotAllowed);
    }
    match auth
        .accounts
        .create_user_with_identity(email, provider, &account.subject, &account.handle)
        .await
    {
        Ok(user) => {
            info!(user = %user.id, provider, "signed up with a provider");
            Ok(user)
        }
        Err(CreateError::EmailTaken) => {
            info!(provider, "refused a sign-up: its email has an account");
            Err(LoginFailure::EmailTaken)
        }
        Err(CreateError::IdentityTaken) => Err(LoginFailure::StartAgain),
        Err(error) => {
            warn!(%error, "cannot create an account");
            Err(LoginFailure::Unavailable)
        }
    }
}

pub fn routes(auth: Arc<Auth>) -> Router {
    Router::new()
        .route("/auth/{providerId}/login", post(log_in))
        .route("/auth/{providerId}/callback", get(callback))
        .with_state(auth)
}

#[cfg(test)]
pub(crate) mod tests;
