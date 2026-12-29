use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Mutex;

use domain::ports::{PortError, PortResult};
use domain::run::CommitId;
use serde::de::DeserializeOwned;
use tracing::debug;

use crate::transport::{Method, Request, Response, Transport};

/// An error of the GitLab adapter itself, boxed into a [`PortError`].
#[derive(Debug, thiserror::Error)]
pub enum GitlabError {
    #[error("{target} answered {status}: {message}")]
    Status {
        target: String,
        status: u16,
        message: String,
    },
    #[error("{target} answered with an unexpected body: {source}")]
    Decode {
        target: String,
        source: serde_json::Error,
    },
    #[error("{0} is not on the forge `{1}`")]
    WrongForge(String, String),
    #[error("the merge request !{number} is at `{found}`, not at the approved {expected}")]
    HeadMoved {
        number: u64,
        expected: CommitId,
        found: CommitId,
    },
    #[error("GitLab kept auto-merge on for the merge request !{number}: {message}")]
    AutoMergeKept { number: u64, message: String },
    #[error("{0}")]
    Unsupported(String),
}

impl From<GitlabError> for PortError {
    fn from(error: GitlabError) -> Self {
        Self::Other(Box::new(error))
    }
}

/// Past this many cached responses the cache starts over: it only grows with the issues and
/// merge requests seen since fournil started, and a cold entry merely costs one full read.
const CACHE_CAPACITY: usize = 10_000;

const PER_PAGE: &str = "100";

/// The longest error message kept from a response body.
const MESSAGE_LIMIT: usize = 500;

struct Cached {
    etag: String,
    response: Response,
}

/// Typed calls over a [`Transport`]: JSON in and out, errors sorted into [`PortError`], every
/// read conditional on the last response's `ETag`.
pub struct Api<T> {
    transport: T,
    cache: Mutex<HashMap<String, Cached>>,
}

impl<T: Transport> Api<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub async fn get<R: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> PortResult<R> {
        let response = self.read(path, owned(query)).await?;
        decode(&target(Method::Get, path, query), &response.body)
    }

    /// `None` for a 404.
    pub async fn get_optional<R: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> PortResult<Option<R>> {
        match self.get(path, query).await {
            Ok(value) => Ok(Some(value)),
            Err(PortError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The raw body, never cached: job logs are large and read once.
    pub async fn get_text(&self, path: &str) -> PortResult<String> {
        let request = Request {
            method: Method::Get,
            path: path.to_owned(),
            query: Vec::new(),
            body: None,
            if_none_match: None,
        };
        Ok(self.call(request).await?.body)
    }

    /// Every page of a list.
    pub async fn get_all<R: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> PortResult<Vec<R>> {
        self.pages(path, query, |_| true).await
    }

    /// The first `limit` items of a list, of the pages they fill and no other.
    pub async fn get_first<R: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        limit: usize,
    ) -> PortResult<Vec<R>> {
        let mut items = self.pages(path, query, |read| read.len() < limit).await?;
        items.truncate(limit);
        Ok(items)
    }

    /// The pages of a list, up to the first after which `more` of what was read says to stop.
    pub async fn pages<R: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        more: impl Fn(&[R]) -> bool,
    ) -> PortResult<Vec<R>> {
        let mut items = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut pairs = owned(query);
            pairs.push(("per_page".into(), PER_PAGE.into()));
            if let Some(page) = &page {
                pairs.push(("page".into(), page.clone()));
            }
            let response = self.read(path, pairs).await?;
            items.extend(decode::<Vec<R>>(
                &target(Method::Get, path, query),
                &response.body,
            )?);
            match response.next_page {
                Some(next) if more(&items) => page = Some(next),
                _ => return Ok(items),
            }
        }
    }

    pub async fn send<R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: serde_json::Value,
    ) -> PortResult<R> {
        let request = Request {
            method,
            path: path.to_owned(),
            query: Vec::new(),
            body: Some(body),
            if_none_match: None,
        };
        let target = request.target();
        let response = self.call(request).await?;
        decode(&target, &response.body)
    }

    /// A write whose answer fournil does not need.
    pub async fn write(
        &self,
        method: Method,
        path: &str,
        body: serde_json::Value,
    ) -> PortResult<()> {
        self.send::<serde::de::IgnoredAny>(method, path, body)
            .await
            .map(|_| ())
    }

    async fn read(&self, path: &str, query: Vec<(String, String)>) -> PortResult<Response> {
        let mut request = Request {
            method: Method::Get,
            path: path.to_owned(),
            query,
            body: None,
            if_none_match: None,
        };
        let key = request.target();
        request.if_none_match = self.lock().get(&key).map(|c| c.etag.clone());
        let response = self.call(request).await?;
        if response.status == 304
            && let Some(cached) = self.lock().get(&key)
        {
            debug!(target = %key, "unchanged since the last read");
            return Ok(cached.response.clone());
        }
        if let Some(etag) = &response.etag {
            let mut cache = self.lock();
            if cache.len() >= CACHE_CAPACITY {
                cache.clear();
            }
            cache.insert(
                key,
                Cached {
                    etag: etag.clone(),
                    response: response.clone(),
                },
            );
        }
        Ok(response)
    }

    async fn call(&self, request: Request) -> PortResult<Response> {
        let target = request.target();
        debug!(%target, "calling GitLab");
        let response = self
            .transport
            .send(request)
            .await
            .map_err(PortError::Transient)?;
        debug!(%target, status = response.status, "GitLab answered");
        sort(target, response)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Cached>> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Sorts an answer by what the caller can do about it.
fn sort(target: String, response: Response) -> PortResult<Response> {
    match response.status {
        200..=299 | 304 => Ok(response),
        404 => Err(PortError::NotFound(target)),
        401 | 403 => Err(PortError::Denied(format!(
            "{target}: {}",
            message(&response.body)
        ))),
        429 => Err(PortError::RateLimited {
            retry_after: response.retry_after,
        }),
        status => {
            let error = GitlabError::Status {
                target,
                status,
                message: message(&response.body),
            };
            if status >= 500 {
                Err(PortError::Transient(Box::new(error)))
            } else {
                Err(error.into())
            }
        }
    }
}

fn owned(query: &[(&str, &str)]) -> Vec<(String, String)> {
    query
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn target(method: Method, path: &str, query: &[(&str, &str)]) -> String {
    Request {
        method,
        path: path.to_owned(),
        query: owned(query),
        body: None,
        if_none_match: None,
    }
    .target()
}

fn decode<R: DeserializeOwned>(target: &str, body: &str) -> PortResult<R> {
    serde_json::from_str(body).map_err(|source| {
        GitlabError::Decode {
            target: target.to_owned(),
            source,
        }
        .into()
    })
}

/// GitLab's `message` or `error` field, or the start of the body.
fn message(body: &str) -> String {
    let parsed: Option<serde_json::Value> = serde_json::from_str(body).ok();
    let text = parsed
        .as_ref()
        .and_then(|v| v.get("message").or_else(|| v.get("error")))
        .map_or_else(
            || body.to_owned(),
            |m| m.as_str().map_or_else(|| m.to_string(), str::to_owned),
        );
    text.chars().take(MESSAGE_LIMIT).collect()
}

/// A path segment with every character but the unreserved ones percent-encoded, `/` included:
/// GitLab takes a project's full path, a branch or a tag as one segment.
#[must_use]
pub fn encode(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
pub mod tests {
    use std::time::Duration;

    use super::*;
    use crate::transport::MockTransport;

    /// One expected request and its canned answer.
    pub struct Route {
        pub target: String,
        pub status: u16,
        pub body: String,
        pub etag: Option<String>,
        pub if_none_match: Option<String>,
        pub next_page: Option<String>,
        pub request_body: Option<serde_json::Value>,
    }

    #[allow(clippy::needless_pass_by_value)] // Callers write `json!(…)` inline.
    pub fn route(target: &str, body: serde_json::Value) -> Route {
        Route {
            target: target.to_owned(),
            status: 200,
            body: body.to_string(),
            etag: None,
            if_none_match: None,
            next_page: None,
            request_body: None,
        }
    }

    impl Route {
        pub fn status(self, status: u16) -> Self {
            Self { status, ..self }
        }

        pub fn etag(self, etag: &str) -> Self {
            Self {
                etag: Some(etag.to_owned()),
                ..self
            }
        }

        pub fn if_none_match(self, etag: &str) -> Self {
            Self {
                if_none_match: Some(etag.to_owned()),
                ..self
            }
        }

        pub fn next_page(self, page: &str) -> Self {
            Self {
                next_page: Some(page.to_owned()),
                ..self
            }
        }

        /// Matches only a request sending exactly this JSON body.
        pub fn expecting(self, body: serde_json::Value) -> Self {
            Self {
                request_body: Some(body),
                ..self
            }
        }

        pub fn text(self, body: &str) -> Self {
            Self {
                body: body.to_owned(),
                ..self
            }
        }
    }

    /// A transport answering each route once, and failing the test on any other request.
    pub fn transport(routes: Vec<Route>) -> MockTransport {
        let mut transport = MockTransport::new();
        for route in routes {
            let response = Response {
                status: route.status,
                etag: route.etag,
                next_page: route.next_page,
                retry_after: None,
                body: route.body,
            };
            let target = route.target;
            let if_none_match = route.if_none_match;
            let request_body = route.request_body;
            transport
                .expect_send()
                .withf(move |r| {
                    r.target() == target
                        && r.if_none_match == if_none_match
                        && request_body
                            .as_ref()
                            .is_none_or(|b| r.body.as_ref() == Some(b))
                })
                .times(1)
                .returning(move |_| {
                    let response = response.clone();
                    Box::pin(async move { Ok(response) })
                });
        }
        transport
    }

    #[tokio::test]
    async fn reads_every_page_of_a_list() {
        let api = Api::new(transport(vec![
            route("GET items?per_page=100", serde_json::json!([1, 2])).next_page("2"),
            route("GET items?per_page=100&page=2", serde_json::json!([3])),
        ]));

        let items: Vec<u32> = api.get_all("items", &[]).await.unwrap();

        assert_eq!(items, [1, 2, 3]);
    }

    #[tokio::test]
    async fn serves_an_unchanged_resource_from_its_last_read() {
        let api = Api::new(transport(vec![
            route("GET items/1", serde_json::json!({"n": 1})).etag("W/\"a\""),
            route("GET items/1", serde_json::json!(null))
                .status(304)
                .if_none_match("W/\"a\""),
        ]));
        let _: serde_json::Value = api.get("items/1", &[]).await.unwrap();

        let second: serde_json::Value = api.get("items/1", &[]).await.unwrap();

        assert_eq!(second, serde_json::json!({"n": 1}));
    }

    async fn answer(status: u16, body: serde_json::Value) -> PortResult<serde_json::Value> {
        let api = Api::new(transport(vec![route("GET a", body).status(status)]));
        api.get("a", &[]).await
    }

    #[tokio::test]
    async fn reports_a_missing_resource_as_not_found() {
        let body = serde_json::json!({"message": "404 Project Not Found"});

        let result = answer(404, body).await;

        assert!(matches!(result, Err(PortError::NotFound(t)) if t == "GET a"));
    }

    #[tokio::test]
    async fn reports_a_refused_credential_as_denied_with_gitlabs_message() {
        let body = serde_json::json!({"message": "403 Forbidden"});

        let result = answer(403, body).await;

        assert!(matches!(result, Err(PortError::Denied(m)) if m.contains("403 Forbidden")));
    }

    #[tokio::test]
    async fn reports_a_server_error_as_transient() {
        let body = serde_json::json!({"message": "boom"});

        let result = answer(502, body).await;

        assert!(matches!(result, Err(PortError::Transient(_))));
    }

    #[tokio::test]
    async fn reports_a_rejected_request_with_gitlabs_message() {
        let body = serde_json::json!({"message": {"title": ["is too long"]}});

        let result = answer(400, body).await;

        assert!(
            matches!(&result, Err(PortError::Other(e)) if e.to_string().contains("400: {\"title\":[\"is too long\"]}")),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn reports_a_rate_limit_with_the_delay_gitlab_asks_for() {
        let mut transport = MockTransport::new();
        transport.expect_send().returning(|_| {
            Box::pin(async {
                Ok(Response {
                    status: 429,
                    retry_after: Some(Duration::from_secs(30)),
                    ..Response::default()
                })
            })
        });
        let api = Api::new(transport);

        let result = api.get::<serde_json::Value>("a", &[]).await;

        assert!(matches!(
            result,
            Err(PortError::RateLimited { retry_after: Some(d) }) if d == Duration::from_secs(30)
        ));
    }

    #[test]
    fn encodes_a_full_path_as_one_segment() {
        let segment = "group/sub group/fournil#1";

        let encoded = encode(segment);

        assert_eq!(encoded, "group%2Fsub%20group%2Ffournil%231");
    }
}
