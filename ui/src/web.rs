//! Serves the single-page app built in `web/`, embedded in the binary by `build.rs`.

use axum::Router;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;

/// One file of the built UI.
pub(crate) struct Asset {
    pub path: &'static str,
    pub content_type: &'static str,
    pub body: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

/// Scripts, styles and fonts come from the UI's own origin, and nothing runs inline: a
/// transcript or a message that slipped markup past React would still run nothing.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; base-uri 'none'; object-src 'none'; \
     frame-ancestors 'none'; form-action 'self'";

/// Vite names every file under `/assets/` after a hash of its content.
const HASHED: &str = "/assets/";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const REVALIDATE: &str = "no-cache";

const NOT_BUILT: &str = "<!doctype html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\">\
     <title>fournil</title></head>\n<body>\n<h1>UI not built</h1>\n<p>This binary was built \
     without the web UI. The API answers under <a href=\"/api/v1\">/api/v1</a>, documented at \
     <a href=\"/docs\">/docs</a>.</p>\n</body>\n</html>\n";

/// Every path the API and the login flow do not answer: the UI's files, and `index.html` for
/// the client-side routes.
pub(crate) fn routes() -> Router {
    routes_with(ASSETS)
}

fn routes_with(assets: &'static [Asset]) -> Router {
    Router::new()
        .fallback(move |method: Method, uri: Uri| async move { serve(assets, &method, uri.path()) })
}

fn serve(assets: &[Asset], method: &Method, path: &str) -> Response {
    if path.starts_with("/api/") || path.starts_with("/auth/") {
        return ApiError::NotFound("resource".to_owned()).into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let find = |path: &str| assets.iter().find(|asset| asset.path == path);
    if let Some(asset) = find(path).filter(|_| path != "/index.html") {
        let cache = if path.starts_with(HASHED) {
            IMMUTABLE
        } else {
            REVALIDATE
        };
        return page(StatusCode::OK, asset.content_type, cache, asset.body);
    }
    if path.starts_with(HASHED) {
        return page(
            StatusCode::NOT_FOUND,
            "text/plain; charset=utf-8",
            REVALIDATE,
            b"not found\n",
        );
    }
    match find("/index.html") {
        Some(index) => page(StatusCode::OK, index.content_type, REVALIDATE, index.body),
        None => page(
            StatusCode::OK,
            "text/html; charset=utf-8",
            REVALIDATE,
            NOT_BUILT.as_bytes(),
        ),
    }
}

fn page(
    status: StatusCode,
    content_type: &'static str,
    cache: &'static str,
    body: &'static [u8],
) -> Response {
    let headers = [
        (header::CONTENT_TYPE, content_type),
        (header::CACHE_CONTROL, cache),
        (header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "same-origin"),
    ]
    .map(|(name, value): (HeaderName, &'static str)| (name, HeaderValue::from_static(value)));
    (status, headers, body).into_response()
}

#[cfg(test)]
mod tests;
