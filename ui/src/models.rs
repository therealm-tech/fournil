//! What the model provider pages need beyond the database: the key that seals credentials,
//! the free call that proves a credential works before it is saved, and pi's list of the
//! Anthropic models with their prices, read once at start-up.

#[cfg(test)]
mod tests;

use std::time::Duration;

use domain::config::AllowedHosts;
use domain::ports::PortResult;
use domain::secret::Secret;
use domain::webhook::ChatKind;
use notifier_webhook::{Chat, ChatPoster, Message};
use store_postgres::credentials::SealingKey;
use url::Url;

use crate::connections::{ForgeChecker, HttpConnectionCheck};

const ANTHROPIC_API: &str = "https://api.anthropic.com";
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// What the Anthropic API asks of an OAuth token on its routes other than messages.
const OAUTH_BETA: &str = "oauth-2025-04-20";

/// A model a provider offers, with its prices in US dollars per million tokens; `None` for a
/// price nobody gave.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogueModel {
    pub id: String,
    pub input_usd_per_mtok: Option<f64>,
    pub output_usd_per_mtok: Option<f64>,
}

impl CatalogueModel {
    /// Whether a budget can count what it spends.
    #[must_use]
    pub fn priced(&self) -> bool {
        self.input_usd_per_mtok.is_some() && self.output_usd_per_mtok.is_some()
    }
}

/// Where the Anthropic models and their prices come from: pi's catalogue.
#[cfg_attr(test, mockall::automock)]
pub trait ModelCatalogue {
    /// # Errors
    ///
    /// The catalogue cannot be read.
    fn anthropic_models(&self) -> Result<Vec<CatalogueModel>, String>;
}

/// The Anthropic models of `catalogue`, none when it cannot be read: the UI serves anyway,
/// offering no Anthropic model.
pub fn anthropic_models(catalogue: &impl ModelCatalogue) -> Vec<CatalogueModel> {
    match catalogue.anthropic_models() {
        Ok(models) => {
            tracing::info!(models = models.len(), "read the Anthropic models of pi");
            models
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "cannot read pi's list of models: no Anthropic model is offered"
            );
            Vec::new()
        }
    }
}

/// What a provider proves with one free call that lists its models.
#[derive(Clone, PartialEq)]
pub enum Probe {
    AnthropicApiKey(Secret),
    ClaudeSubscription(Secret),
    OpenaiCompatible { base_url: Url, key: Option<Secret> },
}

impl std::fmt::Debug for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AnthropicApiKey(_) => f.write_str("AnthropicApiKey(***)"),
            Self::ClaudeSubscription(_) => f.write_str("ClaudeSubscription(***)"),
            Self::OpenaiCompatible { base_url, .. } => f
                .debug_struct("OpenaiCompatible")
                .field("base_url", &base_url.as_str())
                .finish_non_exhaustive(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CheckFailure {
    #[error("the provider refused the credential")]
    Refused,
    #[error("the provider answered {0}")]
    Status(u16),
    #[error("the provider did not answer")]
    Unreachable,
}

/// The call that proves a provider works.
#[cfg_attr(test, mockall::automock)]
pub trait ProviderCheck {
    /// # Errors
    ///
    /// The provider refused the credential, answered anything but success, or did not answer.
    fn check(
        &self,
        probe: Probe,
    ) -> impl std::future::Future<Output = Result<(), CheckFailure>> + Send;
}

/// Lists the provider's models over HTTPS, following no redirect: a provider's answer never
/// sends the request, and its credential, elsewhere.
#[derive(Debug, Clone)]
pub struct HttpCheck {
    http: reqwest::Client,
    anthropic: String,
}

impl HttpCheck {
    /// Against the Anthropic API at `anthropic`, its public one in production.
    ///
    /// # Errors
    ///
    /// The HTTP client cannot be built.
    pub fn new(anthropic: &str) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            http,
            anthropic: anthropic.trim_end_matches('/').to_owned(),
        })
    }
}

impl ProviderCheck for HttpCheck {
    async fn check(&self, probe: Probe) -> Result<(), CheckFailure> {
        let anthropic = format!("{}/v1/models", self.anthropic);
        let request = match &probe {
            Probe::AnthropicApiKey(key) => self
                .http
                .get(&anthropic)
                .header("x-api-key", key.expose())
                .header("anthropic-version", ANTHROPIC_VERSION),
            Probe::ClaudeSubscription(token) => self
                .http
                .get(&anthropic)
                .bearer_auth(token.expose())
                .header("anthropic-version", ANTHROPIC_VERSION)
                .header("anthropic-beta", OAUTH_BETA),
            Probe::OpenaiCompatible { base_url, key } => {
                let url = format!("{}/models", base_url.as_str().trim_end_matches('/'));
                let request = self.http.get(url);
                match key {
                    Some(key) => request.bearer_auth(key.expose()),
                    None => request,
                }
            }
        };
        let response = request.send().await.map_err(|error| {
            tracing::info!(?probe, error = %error.without_url(), "a model provider did not answer");
            CheckFailure::Unreachable
        })?;
        let status = response.status();
        if status.is_success() {
            Ok(())
        } else if matches!(status.as_u16(), 401 | 403) {
            Err(CheckFailure::Refused)
        } else {
            tracing::info!(?probe, %status, "a model provider failed to list its models");
            Err(CheckFailure::Status(status.as_u16()))
        }
    }
}

/// The checks a [`Models`] runs: over HTTP, or a test's mock.
#[derive(Debug)]
pub enum Checker {
    Http(HttpCheck),
    #[cfg(test)]
    Mock(MockProviderCheck),
}

impl ProviderCheck for Checker {
    async fn check(&self, probe: Probe) -> Result<(), CheckFailure> {
        match self {
            Self::Http(http) => http.check(probe).await,
            #[cfg(test)]
            Self::Mock(mock) => mock.check(probe).await,
        }
    }
}

/// What posts the first message of a webhook: over HTTPS, or a test's mock.
#[derive(Debug)]
pub enum ChatSender {
    Http(ChatPoster),
    #[cfg(test)]
    Mock(notifier_webhook::MockChat),
}

impl Chat for ChatSender {
    async fn post(&self, kind: ChatKind, url: &Secret, message: &Message) -> PortResult<()> {
        match self {
            Self::Http(http) => http.post(kind, url, message).await,
            #[cfg(test)]
            Self::Mock(mock) => mock.post(kind, url, message).await,
        }
    }
}

/// The model providers' runtime: the public key, the checks, the Anthropic catalogue.
#[derive(Debug)]
pub struct Models {
    /// `None` without `model_providers.public_key_file`: no provider can then be created or
    /// changed.
    pub key: Option<SealingKey>,
    pub checker: Checker,
    /// What a forge says of a connection's credential.
    pub forges: ForgeChecker,
    /// What proves a webhook.
    pub chat: ChatSender,
    pub anthropic: Vec<CatalogueModel>,
}

impl Models {
    /// Checks against the public Anthropic API.
    ///
    /// # Errors
    ///
    /// The HTTP client cannot be built.
    pub fn new(
        key: Option<SealingKey>,
        anthropic: Vec<CatalogueModel>,
    ) -> Result<Self, reqwest::Error> {
        Ok(Self {
            key,
            checker: Checker::Http(HttpCheck::new(ANTHROPIC_API)?),
            forges: ForgeChecker::Http(HttpConnectionCheck::new()?),
            chat: ChatSender::Http(ChatPoster::new()?),
            anthropic,
        })
    }
}

#[cfg(test)]
impl Models {
    /// No key, a mock that expects no check, no Anthropic model.
    pub fn none() -> Self {
        Self::mocked(None, MockProviderCheck::new(), Vec::new())
    }

    /// Its forge credential checks answered by `check`.
    pub fn with_forges(mut self, check: domain::connection::MockConnectionCheck) -> Self {
        self.forges = ForgeChecker::Mock(check);
        self
    }

    /// Its webhooks' first messages taken by `chat`.
    pub fn with_chat(mut self, chat: notifier_webhook::MockChat) -> Self {
        self.chat = ChatSender::Mock(chat);
        self
    }

    pub fn mocked(
        key: Option<SealingKey>,
        check: MockProviderCheck,
        anthropic: Vec<CatalogueModel>,
    ) -> Self {
        Self {
            key,
            checker: Checker::Mock(check),
            forges: ForgeChecker::Mock(domain::connection::MockConnectionCheck::new()),
            chat: ChatSender::Mock(notifier_webhook::MockChat::new()),
            anthropic,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BaseUrlError {
    #[error("not a URL")]
    Malformed,
    #[error("only https:// URLs are allowed")]
    NotHttps,
    #[error("a URL with a user or a password, a query or a fragment is not allowed")]
    Extra,
    #[error("the operator does not allow this host and port")]
    HostNotAllowed,
}

/// `value` as the base URL of an OpenAI-compatible provider or a GitLab instance, refused unless
/// it is `https://` to a host and port the operator allows: no request reaches anywhere else.
///
/// # Errors
///
/// What makes it unsafe to call.
pub fn base_url(value: &str, hosts: &AllowedHosts) -> Result<Url, BaseUrlError> {
    let url = Url::parse(value).map_err(|_| BaseUrlError::Malformed)?;
    if url.scheme() != "https" {
        return Err(BaseUrlError::NotHttps);
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(BaseUrlError::Extra);
    }
    let host = url.host_str().ok_or(BaseUrlError::Malformed)?;
    let port = url.port_or_known_default().ok_or(BaseUrlError::Malformed)?;
    if hosts.allows(host, port) {
        Ok(url)
    } else {
        Err(BaseUrlError::HostNotAllowed)
    }
}
