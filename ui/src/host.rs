//! Under `--auth none`, the UI answers only requests addressed to it by a loopback name: a page
//! whose domain resolves to 127.0.0.1 (DNS rebinding) reaches the listener, but reads nothing.

use axum::extract::Request;
use axum::http::header;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;

const LOOPBACK: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

pub async fn loopback_only(request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    if host.is_some_and(is_loopback) {
        next.run(request).await
    } else {
        tracing::warn!(?host, "refused a request addressed to another host");
        ApiError::Misdirected.into_response()
    }
}

fn is_loopback(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    LOOPBACK
        .iter()
        .any(|loopback| name.eq_ignore_ascii_case(loopback))
}
