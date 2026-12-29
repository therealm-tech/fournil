//! The REST and GraphQL client under the adapter: installation tokens, conditional requests,
//! pagination, and GitHub's answers sorted into `PortError`s.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use domain::ports::{PortError, PortResult};
use domain::secret::Secret;
use jiff::Timestamp;
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::GithubError;
use crate::auth::{AppKey, Auth, InstallationToken};

const API_VERSION: &str = "2022-11-28";
const PER_PAGE: &str = "per_page=100";

#[derive(Clone)]
struct Cached {
    etag: String,
    body: Vec<u8>,
    next: Option<String>,
}

pub(crate) struct Api {
    http: reqwest::Client,
    base: String,
    graphql: String,
    auth: Auth,
    /// The last answer to every GET, by URL: GitHub does not count a `304 Not Modified`
    /// against the rate limit, which is what keeps polling an unchanged forge cheap.
    cache: Mutex<HashMap<String, Cached>>,
}

#[derive(Deserialize)]
struct Installation {
    id: u64,
    account: Login,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct AccessToken {
    token: String,
    expires_at: Timestamp,
}

#[derive(Deserialize)]
pub(crate) struct GraphQlError {
    pub(crate) message: String,
    #[serde(rename = "type")]
    pub(crate) kind: Option<String>,
    /// Where in the query it happened: a field's name, or an index in a list.
    pub(crate) path: Option<Vec<serde_json::Value>>,
}

#[derive(Deserialize)]
pub(crate) struct GraphQlResponse<T> {
    pub(crate) data: Option<T>,
    #[serde(default)]
    pub(crate) errors: Vec<GraphQlError>,
}

#[derive(Serialize)]
struct GraphQlRequest<'a, V> {
    query: &'a str,
    variables: V,
}

impl Api {
    pub(crate) fn new(api_url: &str, auth: Auth) -> Result<Self, GithubError> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        headers.insert(
            "X-GitHub-Api-Version",
            HeaderValue::from_static(API_VERSION),
        );
        let http = reqwest::Client::builder()
            .user_agent(concat!("fournil/", env!("CARGO_PKG_VERSION")))
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()?;
        let base = api_url.trim_end_matches('/').to_owned();
        Ok(Self {
            http,
            graphql: format!("{base}/graphql"),
            base,
            auth,
            cache: Mutex::default(),
        })
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// The token that reaches the repositories of `owner`: the app's installation token there,
    /// minted again shortly before it expires, or the one token there is.
    pub(crate) async fn token(&self, owner: &str) -> PortResult<Secret> {
        let (key, installations) = match &self.auth {
            Auth::Token(token) => return Ok(token.clone()),
            Auth::App { key, installations } => (key, installations),
        };
        let owner = owner.to_lowercase();
        let mut installations = installations.lock().await;
        let id = if let Some(id) = installations.by_owner.get(&owner) {
            *id
        } else {
            installations.by_owner = self.list_installations(key).await?;
            *installations.by_owner.get(&owner).ok_or_else(|| {
                PortError::Denied(format!("the GitHub App is not installed on `{owner}`"))
            })?
        };
        let now = Timestamp::now();
        if let Some(token) = installations.tokens.get(&id)
            && token.is_fresh(now)
        {
            return Ok(token.token.clone());
        }
        let minted = self.mint_token(key, id).await?;
        debug!(installation = id, expires_at = %minted.expires_at, "minted an installation token");
        let token = minted.token.clone();
        installations.tokens.insert(id, minted);
        Ok(token)
    }

    async fn forget_token(&self, owner: &str) {
        let Auth::App { installations, .. } = &self.auth else {
            return;
        };
        let mut installations = installations.lock().await;
        if let Some(id) = installations.by_owner.get(&owner.to_lowercase()).copied() {
            installations.tokens.remove(&id);
        }
    }

    /// The owners the app is installed on; `None` for a token, which is not.
    pub(crate) async fn owners(&self) -> PortResult<Option<Vec<String>>> {
        let Auth::App { key, .. } = &self.auth else {
            return Ok(None);
        };
        let mut owners: Vec<_> = self.list_installations(key).await?.into_keys().collect();
        owners.sort();
        Ok(Some(owners))
    }

    async fn list_installations(&self, key: &AppKey) -> PortResult<HashMap<String, u64>> {
        let mut found = HashMap::new();
        let mut next = Some(self.url(&format!("/app/installations?{PER_PAGE}")));
        while let Some(url) = next {
            let jwt = key.jwt(Timestamp::now()).map_err(other)?;
            let response = self
                .http
                .get(&url)
                .bearer_auth(jwt.expose())
                .send()
                .await
                .map_err(transient)?;
            let response = check(response, &url).await?;
            next = next_link(response.headers());
            let page: Vec<Installation> =
                decode(&response.bytes().await.map_err(transient)?, &url)?;
            found.extend(
                page.into_iter()
                    .map(|i| (i.account.login.to_lowercase(), i.id)),
            );
        }
        debug!(
            installations = found.len(),
            "listed the app's installations"
        );
        Ok(found)
    }

    async fn mint_token(&self, key: &AppKey, installation: u64) -> PortResult<InstallationToken> {
        let url = self.url(&format!("/app/installations/{installation}/access_tokens"));
        let jwt = key.jwt(Timestamp::now()).map_err(other)?;
        let response = self
            .http
            .post(&url)
            .bearer_auth(jwt.expose())
            .send()
            .await
            .map_err(transient)?;
        let response = check(response, &url).await?;
        let token: AccessToken = decode(&response.bytes().await.map_err(transient)?, &url)?;
        Ok(InstallationToken {
            token: Secret::new(token.token),
            expires_at: token.expires_at,
        })
    }

    async fn execute(
        &self,
        owner: &str,
        request: RequestBuilder,
        url: &str,
    ) -> PortResult<Response> {
        let token = self.token(owner).await?;
        let response = request
            .bearer_auth(token.expose())
            .send()
            .await
            .map_err(transient)?;
        debug!(url, status = response.status().as_u16(), "github request");
        if response.status() == StatusCode::UNAUTHORIZED {
            self.forget_token(owner).await;
        }
        check(response, url).await
    }

    async fn page(&self, owner: &str, url: &str) -> PortResult<Cached> {
        let cached = self.cached(url);
        let mut request = self.http.get(url);
        if let Some(cached) = &cached {
            request = request.header(header::IF_NONE_MATCH, &cached.etag);
        }
        let response = self.execute(owner, request, url).await?;
        if response.status() == StatusCode::NOT_MODIFIED
            && let Some(cached) = cached
        {
            return Ok(cached);
        }
        let next = next_link(response.headers());
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = response.bytes().await.map_err(transient)?.to_vec();
        let page = Cached {
            etag: etag.clone().unwrap_or_default(),
            body,
            next,
        };
        if etag.is_some() {
            self.cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(url.to_owned(), page.clone());
        }
        Ok(page)
    }

    fn cached(&self, url: &str) -> Option<Cached> {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
            .cloned()
    }

    /// One resource, answered from the cache when GitHub says it has not changed.
    pub(crate) async fn get<T: DeserializeOwned>(&self, owner: &str, path: &str) -> PortResult<T> {
        let url = self.url(path);
        let page = self.page(owner, &url).await?;
        decode(&page.body, &url)
    }

    pub(crate) async fn get_optional<T: DeserializeOwned>(
        &self,
        owner: &str,
        path: &str,
    ) -> PortResult<Option<T>> {
        match self.get(owner, path).await {
            Ok(value) => Ok(Some(value)),
            Err(PortError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Every page of a list, 100 items at a time.
    pub(crate) async fn list<T: DeserializeOwned>(
        &self,
        owner: &str,
        path: &str,
    ) -> PortResult<Vec<T>> {
        self.list_with(owner, path, usize::MAX, decode::<Vec<T>>)
            .await
    }

    /// The first `limit` items of a list, of the pages they fill and no other.
    pub(crate) async fn list_first<T: DeserializeOwned>(
        &self,
        owner: &str,
        path: &str,
        limit: usize,
    ) -> PortResult<Vec<T>> {
        self.list_with(owner, path, limit, decode::<Vec<T>>).await
    }

    /// Every page of a list GitHub wraps in an object, under `key`.
    pub(crate) async fn list_in<T: DeserializeOwned>(
        &self,
        owner: &str,
        path: &str,
        key: &str,
    ) -> PortResult<Vec<T>> {
        self.list_first_in(owner, path, key, usize::MAX).await
    }

    /// The first `limit` items of a list GitHub wraps in an object, under `key`.
    pub(crate) async fn list_first_in<T: DeserializeOwned>(
        &self,
        owner: &str,
        path: &str,
        key: &str,
        limit: usize,
    ) -> PortResult<Vec<T>> {
        self.list_with(owner, path, limit, |body, url| {
            let mut wrapper: serde_json::Map<String, serde_json::Value> = decode(body, url)?;
            let items = wrapper.remove(key).unwrap_or_default();
            serde_json::from_value(items).map_err(|source| {
                other(GithubError::Decode {
                    url: url.to_owned(),
                    source,
                })
            })
        })
        .await
    }

    async fn list_with<T>(
        &self,
        owner: &str,
        path: &str,
        limit: usize,
        parse: impl Fn(&[u8], &str) -> PortResult<Vec<T>>,
    ) -> PortResult<Vec<T>> {
        let separator = if path.contains('?') { '&' } else { '?' };
        let mut next = Some(self.url(&format!("{path}{separator}{PER_PAGE}")));
        let mut items = Vec::new();
        while let Some(url) = next.filter(|_| items.len() < limit) {
            let page = self.page(owner, &url).await?;
            items.extend(parse(&page.body, &url)?);
            next = page.next;
        }
        items.truncate(limit);
        Ok(items)
    }

    /// A plain-text resource, such as a job log; GitHub may redirect it to storage, where the
    /// client does not forward the token.
    pub(crate) async fn text(&self, owner: &str, path: &str) -> PortResult<String> {
        let url = self.url(path);
        let response = self.execute(owner, self.http.get(&url), &url).await?;
        response.text().await.map_err(transient)
    }

    pub(crate) async fn send<T: DeserializeOwned>(
        &self,
        owner: &str,
        method: Method,
        path: &str,
        body: &impl Serialize,
    ) -> PortResult<T> {
        let url = self.url(path);
        let response = self
            .execute(owner, self.http.request(method, &url).json(body), &url)
            .await?;
        decode(&response.bytes().await.map_err(transient)?, &url)
    }

    /// A write whose answer fournil does not need, `DELETE` included.
    pub(crate) async fn send_empty(
        &self,
        owner: &str,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> PortResult<()> {
        let url = self.url(path);
        let mut request = self.http.request(method, &url);
        if let Some(body) = body {
            request = request.json(body);
        }
        self.execute(owner, request, &url).await.map(drop)
    }

    pub(crate) async fn graphql<T: DeserializeOwned>(
        &self,
        owner: &str,
        query: &str,
        variables: impl Serialize,
    ) -> PortResult<GraphQlResponse<T>> {
        let url = self.graphql.clone();
        let request = self
            .http
            .post(&url)
            .json(&GraphQlRequest { query, variables });
        let response = self.execute(owner, request, &url).await?;
        let headers = response.headers().clone();
        let answer: GraphQlResponse<T> = decode(&response.bytes().await.map_err(transient)?, &url)?;
        // The one rate limit GitHub reports with a 200.
        if answer
            .errors
            .iter()
            .any(|e| e.kind.as_deref() == Some("RATE_LIMITED"))
        {
            return Err(PortError::RateLimited {
                retry_after: retry_after(&headers, Timestamp::now()),
            });
        }
        Ok(answer)
    }
}

async fn check(response: Response, url: &str) -> PortResult<Response> {
    let status = response.status();
    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        return Ok(response);
    }
    let headers = response.headers().clone();
    let message = response
        .json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|body| body.get("message")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    Err(status_error(
        status,
        &headers,
        url,
        message,
        Timestamp::now(),
    ))
}

/// Whether GitHub answers that its caller asks too much, which it also says with a 403.
pub(crate) fn rate_limited(status: StatusCode, headers: &HeaderMap) -> bool {
    let spent = || {
        headers
            .get("x-ratelimit-remaining")
            .is_some_and(|left| left == "0")
    };
    status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN && (headers.contains_key("retry-after") || spent()))
}

/// Sorts a GitHub error answer by what the caller can do about it.
fn retry_after(headers: &HeaderMap, now: Timestamp) -> Option<Duration> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<i64>().ok())
    };
    header("retry-after")
        .or_else(|| header("x-ratelimit-reset").map(|reset| reset - now.as_second()))
        .map(|secs| Duration::from_secs(secs.max(0).unsigned_abs()))
}

fn status_error(
    status: StatusCode,
    headers: &HeaderMap,
    url: &str,
    message: String,
    now: Timestamp,
) -> PortError {
    if rate_limited(status, headers) {
        return PortError::RateLimited {
            retry_after: retry_after(headers, now),
        };
    }
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            PortError::Denied(format!("{url}: {message}"))
        }
        StatusCode::NOT_FOUND | StatusCode::GONE => PortError::NotFound(url.to_owned()),
        s if s.is_server_error() => transient(GithubError::Status {
            status: s.as_u16(),
            url: url.to_owned(),
            message,
        }),
        s => other(GithubError::Status {
            status: s.as_u16(),
            url: url.to_owned(),
            message,
        }),
    }
}

/// The `rel="next"` URL of a `Link` header.
fn next_link(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::LINK)?
        .to_str()
        .ok()?
        .split(',')
        .find(|part| part.contains("rel=\"next\""))?
        .split(['<', '>'])
        .nth(1)
        .map(str::to_owned)
}

fn decode<T: DeserializeOwned>(body: &[u8], url: &str) -> PortResult<T> {
    serde_json::from_slice(body).map_err(|source| {
        other(GithubError::Decode {
            url: url.to_owned(),
            source,
        })
    })
}

pub(crate) fn transient(error: impl Into<GithubError>) -> PortError {
    PortError::Transient(Box::new(error.into()))
}

pub(crate) fn other(error: impl Into<GithubError>) -> PortError {
    PortError::Other(Box::new(error.into()))
}

/// Whether GitHub refused a write as invalid (422), such as creating what already exists.
pub(crate) fn is_unprocessable(error: &PortError) -> bool {
    matches!(
        error,
        PortError::Other(e) if matches!(
            e.downcast_ref::<GithubError>(),
            Some(GithubError::Status { status: 422, .. })
        )
    )
}

/// Percent-encodes a path segment or a query value.
pub(crate) fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    header::HeaderName::from_static(k),
                    HeaderValue::from_str(v).unwrap(),
                )
            })
            .collect()
    }

    fn now() -> Timestamp {
        Timestamp::from_second(1_800_000_000).unwrap()
    }

    #[test]
    fn an_exhausted_primary_limit_waits_until_its_reset() {
        let headers = headers(&[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "1800000042"),
        ]);

        let error = status_error(StatusCode::FORBIDDEN, &headers, "u", String::new(), now());

        assert!(matches!(
            error,
            PortError::RateLimited { retry_after: Some(d) } if d == Duration::from_secs(42)
        ));
    }

    #[test]
    fn a_secondary_limit_waits_for_its_retry_after() {
        let headers = headers(&[("retry-after", "30")]);

        let error = status_error(StatusCode::FORBIDDEN, &headers, "u", String::new(), now());

        assert!(matches!(
            error,
            PortError::RateLimited { retry_after: Some(d) } if d == Duration::from_secs(30)
        ));
    }

    #[test]
    fn a_forbidden_answer_with_quota_left_is_a_denial() {
        let headers = headers(&[("x-ratelimit-remaining", "4999")]);

        let error = status_error(
            StatusCode::FORBIDDEN,
            &headers,
            "u",
            "Resource not accessible by integration".into(),
            now(),
        );

        assert!(matches!(error, PortError::Denied(m) if m.contains("not accessible")));
    }

    #[test]
    fn sorts_the_other_statuses_by_what_the_caller_can_do() {
        let cases = [
            (StatusCode::UNAUTHORIZED, "denied"),
            (StatusCode::NOT_FOUND, "not found"),
            (StatusCode::GONE, "not found"),
            (StatusCode::BAD_GATEWAY, "transient"),
            (StatusCode::UNPROCESSABLE_ENTITY, "other"),
        ];

        for (status, expected) in cases {
            let error = status_error(status, &HeaderMap::new(), "u", String::new(), now());

            let kind = match error {
                PortError::Denied(_) => "denied",
                PortError::NotFound(_) => "not found",
                PortError::Transient(_) => "transient",
                PortError::Other(_) => "other",
                PortError::RateLimited { .. } => "rate limited",
            };
            assert_eq!(kind, expected, "{status}");
        }
    }

    #[test]
    fn follows_the_next_link_only() {
        let headers = headers(&[(
            "link",
            "<https://api.github.com/x?page=1>; rel=\"prev\", <https://api.github.com/x?page=3>; rel=\"next\"",
        )]);

        let next = next_link(&headers);

        assert_eq!(next.as_deref(), Some("https://api.github.com/x?page=3"));
    }

    #[test]
    fn encodes_everything_but_unreserved_characters() {
        let value = "fournil/12 v1.0+b";

        let encoded = encode(value);

        assert_eq!(encoded, "fournil%2F12%20v1.0%2Bb");
    }

    mod against_a_fake_github {
        use serde_json::json;
        use wiremock::matchers::{header as has_header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use super::*;
        use crate::testing::{BASE, forge, forge_on, installed_app, received, respond};

        #[derive(Debug, PartialEq, Deserialize)]
        struct Named {
            name: String,
        }

        #[tokio::test]
        async fn reuses_a_fresh_installation_token() {
            let (server, forge) = forge().await;
            respond(&server, "GET", BASE, 200, json!({ "name": "shop" })).await;

            for _ in 0..2 {
                let _: Named = forge.api.get("acme", BASE).await.unwrap();
            }

            let minted = received(&server, "POST", "/app/installations/7/access_tokens").await;
            assert_eq!(minted.len(), 1);
        }

        #[tokio::test]
        async fn mints_a_new_token_when_the_cached_one_is_about_to_expire() {
            let server = MockServer::start().await;
            let soon = (Timestamp::now() + jiff::SignedDuration::from_mins(2)).to_string();
            installed_app(&server, &soon).await;
            respond(&server, "GET", BASE, 200, json!({ "name": "shop" })).await;
            let forge = forge_on(&server);

            for _ in 0..2 {
                let _: Named = forge.api.get("acme", BASE).await.unwrap();
            }

            let minted = received(&server, "POST", "/app/installations/7/access_tokens").await;
            assert_eq!(minted.len(), 2);
        }

        #[tokio::test]
        async fn sends_the_installation_token_and_never_the_jwt_to_the_api() {
            let (server, forge) = forge().await;
            respond(&server, "GET", BASE, 200, json!({ "name": "shop" })).await;

            let _: Named = forge.api.get("acme", BASE).await.unwrap();

            let requests = received(&server, "GET", BASE).await;
            assert_eq!(requests[0].headers["authorization"], "Bearer ghs_test");
        }

        #[tokio::test]
        async fn refuses_an_owner_the_app_is_not_installed_on() {
            let (_server, forge) = forge().await;

            let result: PortResult<Named> = forge.api.get("elsewhere", "/repos/elsewhere/x").await;

            assert!(matches!(result, Err(PortError::Denied(m)) if m.contains("elsewhere")));
        }

        #[tokio::test]
        async fn answers_an_unchanged_resource_from_the_cache() {
            let (server, forge) = forge().await;
            Mock::given(method("GET"))
                .and(path(BASE))
                .and(has_header("if-none-match", "\"v1\""))
                .respond_with(ResponseTemplate::new(304))
                .with_priority(1)
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(BASE))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("etag", "\"v1\"")
                        .set_body_json(json!({ "name": "shop" })),
                )
                .expect(1)
                .mount(&server)
                .await;
            let first: Named = forge.api.get("acme", BASE).await.unwrap();

            let second: Named = forge.api.get("acme", BASE).await.unwrap();

            assert_eq!(second, first);
        }

        #[tokio::test]
        async fn reads_every_page_of_a_list() {
            let (server, forge) = forge().await;
            let next = format!("<{}{BASE}/labels?page=2>; rel=\"next\"", server.uri());
            Mock::given(method("GET"))
                .and(path(format!("{BASE}/labels")))
                .and(wiremock::matchers::query_param("page", "2"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([{ "name": "b" }])))
                .with_priority(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(format!("{BASE}/labels")))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("link", next.as_str())
                        .set_body_json(json!([{ "name": "a" }])),
                )
                .mount(&server)
                .await;

            let labels: Vec<Named> = forge
                .api
                .list("acme", &format!("{BASE}/labels"))
                .await
                .unwrap();

            let names: Vec<_> = labels.into_iter().map(|l| l.name).collect();
            assert_eq!(names, ["a", "b"]);
        }
    }
}
