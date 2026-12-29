//! Fournil's API, as an API token reaches it.

use std::time::Duration;

use domain::secret::Secret;
use reqwest::redirect::Policy;
use reqwest::{Method, RequestBuilder};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use url::{Host, Url};

/// Past the minute the API may take to open a ticket.
const TIMEOUT: Duration = Duration::from_secs(90);

/// The most items the API puts on a page.
const PER_PAGE: u32 = 100;

/// More pages than a workspace has of anything read here.
const MAX_PAGES: u32 = 20;

#[derive(Debug, thiserror::Error)]
pub enum AddressError {
    #[error("`{0}` is no URL")]
    Invalid(String),
    #[error(
        "`{0}` would send the API token in the clear: use `https://`, or `http://` on the loopback"
    )]
    Clear(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("cannot reach Fournil: {0}")]
    Unreachable(#[source] reqwest::Error),
    /// The answer may have been lost after the work was done.
    #[error(
        "lost Fournil's answer: the issue may have been opened, look on the forge before trying \
         again"
    )]
    Lost,
    #[error("{0}")]
    Refused(String),
    #[error("Fournil answered {0}")]
    Unexplained(reqwest::StatusCode),
    #[error("Fournil's answer does not read: is this the address of its web UI?")]
    Unreadable,
    #[error("the API token belongs to no workspace any more")]
    NoWorkspace,
}

#[derive(Debug, Deserialize)]
struct Problem {
    #[serde(rename = "type")]
    kind: String,
    title: String,
    detail: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Page<T> {
    items: Vec<T>,
    total: u64,
}

#[derive(Debug, Deserialize)]
struct Workspace {
    slug: String,
}

#[derive(Debug, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub id: String,
    pub url: String,
    pub project_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewTicket {
    pub repository_id: String,
    pub title: String,
    pub description: String,
    pub acceptance_criteria: Vec<String>,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct Created {
    pub id: String,
    pub url: String,
}

/// The API at one address, read with one token.
#[derive(Debug, Clone)]
pub struct Api {
    http: reqwest::Client,
    base: Url,
    token: Secret,
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(name)) => name == "localhost",
        None => false,
    }
}

impl Api {
    /// The API of the web UI at `address`.
    ///
    /// # Errors
    ///
    /// An address that is no URL, or that would send the token in the clear.
    ///
    /// # Panics
    ///
    /// When the TLS backend cannot start.
    pub fn new(address: &str, token: Secret) -> Result<Self, AddressError> {
        let mut base = Url::parse(address).map_err(|_| AddressError::Invalid(address.into()))?;
        match base.scheme() {
            "https" => {}
            "http" if is_loopback(&base) => {}
            "http" => return Err(AddressError::Clear(address.into())),
            _ => return Err(AddressError::Invalid(address.into())),
        }
        base.set_query(None);
        base.set_fragment(None);
        let mut http = reqwest::Client::builder()
            // An answer never sends the token elsewhere.
            .redirect(Policy::none())
            .user_agent(concat!("fournil-mcp/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(TIMEOUT);
        if base.scheme() == "http" {
            // `HTTP_PROXY` applies to the loopback too, and would carry the token in the clear.
            http = http.no_proxy();
        }
        let http = http.build().expect("the TLS backend starts");
        Ok(Self { http, base, token })
    }

    fn request(&self, method: Method, path: &[&str]) -> RequestBuilder {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("an http URL has a path")
            .pop_if_empty()
            .extend(["api", "v1"])
            .extend(path);
        self.http
            .request(method, url)
            .bearer_auth(self.token.expose())
    }

    async fn pages<T: DeserializeOwned>(
        &self,
        path: &[&str],
        filters: &str,
    ) -> Result<Vec<T>, ApiError> {
        let mut items = Vec::new();
        for page in 1..=MAX_PAGES {
            let mut request = self.request(Method::GET, path).build();
            if let Ok(request) = &mut request {
                let query = format!("page={page}&perPage={PER_PAGE}{filters}");
                request.url_mut().set_query(Some(&query));
            }
            let request = request.map_err(ApiError::Unreachable)?;
            let answer = self.http.execute(request).await;
            let read: Page<T> = answered(answer.map_err(ApiError::Unreachable)?).await?;
            let last = read.items.is_empty();
            items.extend(read.items);
            if last || items.len() as u64 >= read.total {
                break;
            }
        }
        Ok(items)
    }

    /// The slug of the one workspace the token reads, asked each time: it may be renamed.
    async fn workspace(&self) -> Result<String, ApiError> {
        let answer = self.request(Method::GET, &["workspaces"]).send().await;
        let workspaces: Vec<Workspace> = answered(answer.map_err(ApiError::Unreachable)?).await?;
        let first = workspaces.into_iter().next();
        first.map(|w| w.slug).ok_or(ApiError::NoWorkspace)
    }

    /// The projects of the workspace, and the repositories it manages.
    ///
    /// # Errors
    ///
    /// The API's.
    pub async fn projects(&self) -> Result<(Vec<Project>, Vec<Repository>), ApiError> {
        let slug = self.workspace().await?;
        let projects = self.pages(&["workspaces", &slug, "projects"], "").await?;
        let repositories = self
            .pages(&["workspaces", &slug, "repositories"], "&usage=managed")
            .await?;
        Ok((projects, repositories))
    }

    /// Opens `ticket`.
    ///
    /// # Errors
    ///
    /// The API's: [`ApiError::Lost`] when the issue may be there all the same.
    pub async fn create(&self, ticket: &NewTicket) -> Result<Created, ApiError> {
        let slug = self.workspace().await?;
        let answer = self
            .request(Method::POST, &["workspaces", &slug, "tickets"])
            .json(ticket)
            .send()
            .await
            .map_err(|error| {
                if error.is_connect() {
                    ApiError::Unreachable(error)
                } else {
                    ApiError::Lost
                }
            })?;
        let status = answer.status();
        let failed = status.is_server_error() || status == reqwest::StatusCode::REQUEST_TIMEOUT;
        match answered(answer).await {
            // A proxy in front may have given up on an answer that was coming.
            Err(ApiError::Unreadable) => Err(ApiError::Lost),
            Err(ApiError::Unexplained(_)) if failed => Err(ApiError::Lost),
            other => other,
        }
    }
}

/// The body of a success, or what the API says of a failure.
async fn answered<T: DeserializeOwned>(answer: reqwest::Response) -> Result<T, ApiError> {
    let status = answer.status();
    if status.is_success() {
        return answer.json().await.map_err(|_| ApiError::Unreadable);
    }
    // Fournil's types are bare words, a gateway's are `about:blank` or a URL.
    let problem = answer.json::<Problem>().await.ok();
    let Some(problem) = problem.filter(|p| !p.kind.contains(':')) else {
        return Err(ApiError::Unexplained(status));
    };
    tracing::debug!(%status, title = problem.title, "the API refused a call");
    Err(ApiError::Refused(match problem.detail {
        Some(detail) => format!("{}: {detail}", problem.title),
        None => problem.title,
    }))
}
