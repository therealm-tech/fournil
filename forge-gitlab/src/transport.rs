use std::fmt;
use std::future::Future;
use std::time::Duration;

use domain::ports::BoxError;
use domain::secret::Secret;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        })
    }
}

/// One call to the REST API, its path relative to `/api/v4` and already percent-encoded.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: Method,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<serde_json::Value>,
    pub if_none_match: Option<String>,
}

impl Request {
    /// The method, path and query, as they identify the request in logs and in the cache.
    #[must_use]
    pub fn target(&self) -> String {
        let mut target = format!("{} {}", self.method, self.path);
        for (i, (key, value)) in self.query.iter().enumerate() {
            target.push(if i == 0 { '?' } else { '&' });
            target.push_str(key);
            target.push('=');
            target.push_str(value);
        }
        target
    }
}

/// A call made for a person rather than with the operator's token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonalRequest {
    /// `POST /oauth/token`: trades an authorization code for the person's token.
    Redeem(Vec<(&'static str, Secret)>),
    /// `GET /api/v4/user` with the person's own token.
    CurrentUser(Secret),
    /// `GET /api/v4/projects/:id` with the person's own token: whether that token reads it.
    Project { path: String, token: Secret },
}

impl PersonalRequest {
    /// What identifies the request in logs: never a value it carries.
    #[must_use]
    pub fn target(&self) -> &'static str {
        match self {
            Self::Redeem(_) => "POST oauth/token",
            Self::CurrentUser(_) => "GET user",
            Self::Project { .. } => "GET project",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Response {
    pub status: u16,
    pub etag: Option<String>,
    /// GitLab's `x-next-page` header, absent or empty on the last page.
    pub next_page: Option<String>,
    pub retry_after: Option<Duration>,
    pub body: String,
}

/// What carries a request to GitLab: HTTPS in production, a mock in the tests.
#[cfg_attr(test, mockall::automock)]
pub trait Transport: Send + Sync {
    fn send(&self, request: Request) -> impl Future<Output = Result<Response, BoxError>> + Send;

    fn send_personal(
        &self,
        request: PersonalRequest,
    ) -> impl Future<Output = Result<Response, BoxError>> + Send;
}

const API_PATH: &str = "/api/v4";

/// The REST API of one GitLab instance, authenticated with an access token.
pub struct HttpTransport {
    client: reqwest::Client,
    api_url: String,
    token: Secret,
}

/// Why the transport to a GitLab instance cannot be built.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    /// The token would travel in cleartext.
    #[error("{0} is not an https:// URL")]
    NotHttps(String),
    #[error(transparent)]
    Client(#[from] reqwest::Error),
}

impl HttpTransport {
    /// # Errors
    ///
    /// `web_url` is not an `https://` URL, or the TLS backend fails to initialise.
    pub fn new(web_url: &str, token: Secret) -> Result<Self, TransportError> {
        if !web_url.starts_with("https://") {
            return Err(TransportError::NotHttps(web_url.to_owned()));
        }
        let client = reqwest::Client::builder()
            .https_only(true)
            .user_agent(concat!("fournil/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_mins(1))
            .build()?;
        Ok(Self {
            client,
            api_url: format!("{}{API_PATH}", web_url.trim_end_matches('/')),
            token,
        })
    }
}

impl Transport for HttpTransport {
    async fn send(&self, request: Request) -> Result<Response, BoxError> {
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Delete => reqwest::Method::DELETE,
        };
        let mut builder = self
            .client
            .request(method, format!("{}/{}", self.api_url, request.path))
            .header("PRIVATE-TOKEN", self.token.expose())
            .query(&request.query);
        if let Some(etag) = &request.if_none_match {
            builder = builder.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        into_response(builder.send().await?).await
    }

    async fn send_personal(&self, request: PersonalRequest) -> Result<Response, BoxError> {
        let builder = match request {
            PersonalRequest::Redeem(form) => {
                let form: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.expose())).collect();
                self.client
                    .post(format!(
                        "{}/oauth/token",
                        self.api_url.trim_end_matches(API_PATH)
                    ))
                    .header(reqwest::header::ACCEPT, "application/json")
                    .form(&form)
            }
            PersonalRequest::CurrentUser(token) => self
                .client
                .get(format!("{}/user", self.api_url))
                .bearer_auth(token.expose()),
            PersonalRequest::Project { path, token } => self
                .client
                .get(format!("{}/{path}", self.api_url))
                .bearer_auth(token.expose()),
        };
        into_response(builder.send().await?).await
    }
}

async fn into_response(response: reqwest::Response) -> Result<Response, BoxError> {
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let etag = header("etag");
    let next_page = header("x-next-page").filter(|p| !p.is_empty());
    let retry_after = header("retry-after")
        .and_then(|s| s.parse().ok())
        .map(Duration::from_secs);
    let status = response.status().as_u16();
    let body = response.text().await?;
    Ok(Response {
        status,
        etag,
        next_page,
        retry_after,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_an_instance_that_would_receive_the_token_in_cleartext() {
        let url = "http://gitlab.corp.example";

        let transport = HttpTransport::new(url, Secret::new("glpat-test"));

        assert!(matches!(transport, Err(TransportError::NotHttps(u)) if u == url));
    }
}
