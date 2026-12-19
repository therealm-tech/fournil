//! The login providers: OAuth's authorization code flow with PKCE (RFC 6749 §4.1, RFC 7636),
//! against an `OpenID` Connect provider found by discovery, GitLab's own `OpenID` Connect, or
//! GitHub's OAuth. The person's token is read once, for who they are, and dropped.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use domain::config::{LoginProvider, LoginProviderKind};
use domain::secret::Secret;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::sync::OnceCell;
use tracing::debug;

const GITHUB_URL: &str = "https://github.com";
const GITHUB_API_URL: &str = "https://api.github.com";
const GITLAB_URL: &str = "https://gitlab.com";
/// What a provider may answer at most: far above any discovery document or user.
const MAX_BODY: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum OAuthError {
    #[error("cannot read the client secret of the login provider `{id}` from {path}")]
    ClientSecret {
        id: String,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot build the HTTP client")]
    Client(#[source] reqwest::Error),
    #[error("{0} did not answer")]
    Unreachable(String, #[source] reqwest::Error),
    #[error("{0} answered {1}")]
    Status(String, u16),
    #[error("{0} answered more than {MAX_BODY} bytes")]
    TooLarge(String),
    #[error("{0} answered something else than expected")]
    Unexpected(String),
    #[error("the provider refused the authorization code")]
    Refused,
    #[error("the discovery document names the issuer `{found}`, not `{expected}`")]
    Issuer { expected: String, found: String },
    #[error("{0} is not an https:// URL")]
    NotHttps(String),
}

/// Who a provider says signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderAccount {
    /// The provider's immutable id for the account.
    pub subject: String,
    /// Its current name there, for display only.
    pub handle: String,
    /// Its email, only when the provider verified it.
    pub verified_email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Endpoints {
    authorization: String,
    token: String,
    userinfo: String,
    /// Whether the token endpoint takes the client's secret in the form rather than as HTTP
    /// Basic.
    secret_in_form: bool,
}

#[derive(Debug)]
enum Flavor {
    /// The endpoints come from the issuer's discovery document, read at the first login and
    /// kept: a failed read is tried again at the next.
    Oidc {
        issuer: String,
        endpoints: OnceCell<Endpoints>,
    },
    Github {
        url: String,
        api_url: String,
    },
}

/// One provider, as the configuration declares it.
#[derive(Debug)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub kind: LoginProviderKind,
    client_id: String,
    client_secret: Secret,
    flavor: Flavor,
}

/// The providers of the configuration, and the client they are reached with.
#[derive(Debug)]
pub struct Providers {
    http: reqwest::Client,
    https_only: bool,
    list: Vec<Provider>,
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: String,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Vec<String>,
}

/// The answer of a token endpoint. Not `Debug`: it holds the person's token.
#[derive(Deserialize)]
struct TokenAnswer {
    access_token: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct UserInfo {
    sub: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_verified: Option<Verified>,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

/// `email_verified`, which some providers send as a string.
#[derive(Deserialize)]
#[serde(untagged)]
enum Verified {
    Bool(bool),
    Text(String),
}

impl Verified {
    fn is_true(&self) -> bool {
        match self {
            Self::Bool(value) => *value,
            Self::Text(value) => value == "true",
        }
    }
}

#[derive(Deserialize)]
struct GithubUser {
    id: u64,
    login: String,
}

#[derive(Deserialize)]
struct GithubEmail {
    email: String,
    primary: bool,
    verified: bool,
}

impl Providers {
    /// Reads the client secret of each provider. `https_only` refuses every URL but
    /// `https://`, discovered ones included: off in tests only.
    ///
    /// # Errors
    ///
    /// A secret file that cannot be read, or a TLS backend that fails to start.
    pub fn new(config: &[LoginProvider], https_only: bool) -> Result<Self, OAuthError> {
        let http = reqwest::Client::builder()
            .https_only(https_only)
            .user_agent(concat!("fournil/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(OAuthError::Client)?;
        let providers = config
            .iter()
            .map(|provider| {
                let secret =
                    std::fs::read_to_string(&provider.client_secret_file).map_err(|source| {
                        OAuthError::ClientSecret {
                            id: provider.id.clone(),
                            path: provider.client_secret_file.clone(),
                            source,
                        }
                    })?;
                let flavor = match provider.kind {
                    LoginProviderKind::Oidc => Flavor::Oidc {
                        issuer: provider.issuer.clone().unwrap_or_default(),
                        endpoints: OnceCell::new(),
                    },
                    LoginProviderKind::Gitlab => Flavor::Oidc {
                        issuer: provider
                            .url
                            .clone()
                            .unwrap_or_else(|| GITLAB_URL.to_owned()),
                        endpoints: OnceCell::new(),
                    },
                    LoginProviderKind::Github => Flavor::Github {
                        url: provider
                            .url
                            .clone()
                            .unwrap_or_else(|| GITHUB_URL.to_owned()),
                        api_url: provider
                            .api_url
                            .clone()
                            .unwrap_or_else(|| GITHUB_API_URL.to_owned()),
                    },
                };
                Ok(Provider {
                    id: provider.id.clone(),
                    name: provider.display_name().to_owned(),
                    kind: provider.kind,
                    client_id: provider.client_id.clone(),
                    client_secret: Secret::new(secret.trim()),
                    flavor,
                })
            })
            .collect::<Result<_, OAuthError>>()?;
        Ok(Self {
            http,
            https_only,
            list: providers,
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = &Provider> {
        self.list.iter()
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Provider> {
        self.list.iter().find(|p| p.id == id)
    }

    /// The provider's authorization page, asking for the identity and the email only.
    ///
    /// # Errors
    ///
    /// A discovery document that cannot be read.
    pub async fn authorization_url(
        &self,
        provider: &Provider,
        redirect_uri: &str,
        state: &str,
        code_challenge: &str,
    ) -> Result<String, OAuthError> {
        let (endpoint, scope) = match &provider.flavor {
            Flavor::Oidc { .. } => (
                self.endpoints(provider).await?.authorization,
                "openid email profile",
            ),
            Flavor::Github { url, .. } => (
                format!("{}/login/oauth/authorize", url.trim_end_matches('/')),
                "read:user user:email",
            ),
        };
        let url = reqwest::Url::parse_with_params(
            &endpoint,
            [
                ("response_type", "code"),
                ("client_id", provider.client_id.as_str()),
                ("redirect_uri", redirect_uri),
                ("scope", scope),
                ("state", state),
                ("code_challenge", code_challenge),
                ("code_challenge_method", "S256"),
            ],
        )
        .map_err(|_| OAuthError::Unexpected(endpoint.clone()))?;
        Ok(url.into())
    }

    /// Trades the code for the person's token, reads who they are with it, and drops it.
    ///
    /// # Errors
    ///
    /// A provider that refuses the code, fails, or answers what it should not.
    pub async fn identify(
        &self,
        provider: &Provider,
        code: &Secret,
        redirect_uri: &str,
        code_verifier: &Secret,
    ) -> Result<ProviderAccount, OAuthError> {
        match &provider.flavor {
            Flavor::Oidc { .. } => {
                let endpoints = self.endpoints(provider).await?;
                let token = self
                    .redeem(
                        provider,
                        &endpoints.token,
                        endpoints.secret_in_form,
                        code,
                        redirect_uri,
                        code_verifier,
                    )
                    .await?;
                let info: UserInfo = self.fetch(&endpoints.userinfo, Some(&token)).await?;
                drop(token);
                let verified = info.email_verified.as_ref().is_some_and(Verified::is_true);
                let handle = info
                    .preferred_username
                    .or(info.nickname)
                    .or(info.name)
                    .or_else(|| info.email.clone())
                    .unwrap_or_else(|| info.sub.clone());
                debug!(provider = %provider.id, verified, "read whose token the login gave");
                Ok(ProviderAccount {
                    subject: info.sub,
                    handle,
                    verified_email: info.email.filter(|_| verified),
                })
            }
            Flavor::Github { url, api_url } => {
                let endpoint = format!("{}/login/oauth/access_token", url.trim_end_matches('/'));
                let token = self
                    .redeem(provider, &endpoint, true, code, redirect_uri, code_verifier)
                    .await?;
                let api = api_url.trim_end_matches('/');
                let user: GithubUser = self.fetch(&format!("{api}/user"), Some(&token)).await?;
                // A GitHub App without the email permission answers 403 or 404: the account
                // then signs up nowhere, but still links and signs in.
                let emails: Vec<GithubEmail> = match self
                    .fetch(&format!("{api}/user/emails"), Some(&token))
                    .await
                {
                    Ok(emails) => emails,
                    Err(OAuthError::Status(_, 403 | 404)) => Vec::new(),
                    Err(error) => return Err(error),
                };
                drop(token);
                let verified_email = emails
                    .into_iter()
                    .find(|e| e.primary && e.verified)
                    .map(|e| e.email);
                debug!(provider = %provider.id, login = %user.login, verified = verified_email.is_some(), "read whose token the login gave");
                Ok(ProviderAccount {
                    subject: user.id.to_string(),
                    handle: user.login,
                    verified_email,
                })
            }
        }
    }

    async fn endpoints(&self, provider: &Provider) -> Result<Endpoints, OAuthError> {
        let Flavor::Oidc { issuer, endpoints } = &provider.flavor else {
            return Err(OAuthError::Unexpected(provider.id.clone()));
        };
        let found = endpoints
            .get_or_try_init(|| async {
                let issuer = issuer.trim_end_matches('/');
                let url = format!("{issuer}/.well-known/openid-configuration");
                let discovery: Discovery = self.fetch(&url, None).await?;
                if discovery.issuer.trim_end_matches('/') != issuer {
                    return Err(OAuthError::Issuer {
                        expected: issuer.to_owned(),
                        found: discovery.issuer,
                    });
                }
                for endpoint in [
                    &discovery.authorization_endpoint,
                    &discovery.token_endpoint,
                    &discovery.userinfo_endpoint,
                ] {
                    if self.https_only && !endpoint.starts_with("https://") {
                        return Err(OAuthError::NotHttps(endpoint.clone()));
                    }
                }
                debug!(provider = %provider.id, "read the provider's discovery document");
                Ok(Endpoints {
                    authorization: discovery.authorization_endpoint,
                    token: discovery.token_endpoint,
                    userinfo: discovery.userinfo_endpoint,
                    secret_in_form: discovery
                        .token_endpoint_auth_methods_supported
                        .iter()
                        .any(|m| m == "client_secret_post"),
                })
            })
            .await?;
        Ok(found.clone())
    }

    async fn redeem(
        &self,
        provider: &Provider,
        endpoint: &str,
        secret_in_form: bool,
        code: &Secret,
        redirect_uri: &str,
        code_verifier: &Secret,
    ) -> Result<Secret, OAuthError> {
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code.expose()),
            ("redirect_uri", redirect_uri),
            ("code_verifier", code_verifier.expose()),
            ("client_id", provider.client_id.as_str()),
        ];
        let mut request = self
            .http
            .post(endpoint)
            .header(reqwest::header::ACCEPT, "application/json");
        if secret_in_form {
            form.push(("client_secret", provider.client_secret.expose()));
        } else {
            // RFC 6749 §2.3.1: each part is form-encoded before the Basic encoding.
            let encode = |value: &str| {
                url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
            };
            let credentials = format!(
                "{}:{}",
                encode(&provider.client_id),
                encode(provider.client_secret.expose())
            );
            request = request.header(
                reqwest::header::AUTHORIZATION,
                format!("Basic {}", STANDARD.encode(credentials)),
            );
        }
        let response = request
            .form(&form)
            .send()
            .await
            .map_err(|e| OAuthError::Unreachable(endpoint.to_owned(), e))?;
        let status = response.status().as_u16();
        debug!(provider = %provider.id, status, "redeemed the authorization code");
        if matches!(status, 400 | 401) {
            return Err(OAuthError::Refused);
        }
        // serde's message may quote the body, and the body holds the token.
        let answer: TokenAnswer = decode(endpoint, response).await?;
        match answer.access_token {
            Some(token) if answer.error.is_none() => Ok(Secret::new(token)),
            _ => Err(OAuthError::Refused),
        }
    }

    async fn fetch<T: DeserializeOwned>(
        &self,
        url: &str,
        token: Option<&Secret>,
    ) -> Result<T, OAuthError> {
        let mut request = self
            .http
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(token) = token {
            request = request.bearer_auth(token.expose());
        }
        let response = request
            .send()
            .await
            .map_err(|e| OAuthError::Unreachable(url.to_owned(), e))?;
        debug!(
            url,
            status = response.status().as_u16(),
            "login provider answered"
        );
        decode(url, response).await
    }
}

/// The JSON body of a successful answer, read up to [`MAX_BODY`] bytes.
async fn decode<T: DeserializeOwned>(
    url: &str,
    mut response: reqwest::Response,
) -> Result<T, OAuthError> {
    let status = response.status();
    if !status.is_success() {
        return Err(OAuthError::Status(url.to_owned(), status.as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| OAuthError::Unreachable(url.to_owned(), e))?
    {
        if body.len() + chunk.len() > MAX_BODY {
            return Err(OAuthError::TooLarge(url.to_owned()));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| OAuthError::Unexpected(url.to_owned()))
}

#[cfg(test)]
mod tests;
