use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use schemars::JsonSchema;
use serde::Serialize;

/// Every failure of the API, answered as `application/problem+json` (RFC 9457).
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("not implemented")]
    NotImplemented,
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Invalid(#[from] validator::ValidationErrors),
    /// A JSON body of the wrong shape: a field of another type, out of its type's range, or
    /// unknown.
    #[error("the body does not have the shape the operation takes")]
    InvalidBody(String),
    #[error("log in on a forge first")]
    Unauthenticated,
    /// A change to the session from a page of another site.
    #[error("refused a request from another site")]
    CrossSite,
    #[error("API tokens need the UI's --session-key-file")]
    TokensDisabled,
    /// A token asked for another, which could otherwise outlive every session.
    #[error("create API tokens from a browser session")]
    SessionRequired,
    /// Also what a resource the caller may not read answers, so that its existence stays
    /// hidden.
    #[error("{0} not found")]
    NotFound(String),
    #[error("the forge did not answer")]
    Forge,
    #[error("without authentication, this UI answers only at localhost, 127.0.0.1 or [::1]")]
    Misdirected,
}

/// The body of every error.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProblemResponse {
    /// A stable code naming the kind of failure.
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub title: String,
    pub status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl ApiError {
    fn status(&self) -> StatusCode {
        match self {
            Self::NotImplemented => StatusCode::NOT_IMPLEMENTED,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Invalid(_) | Self::InvalidBody(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            Self::CrossSite | Self::TokensDisabled | Self::SessionRequired => StatusCode::FORBIDDEN,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Forge => StatusCode::BAD_GATEWAY,
            Self::Misdirected => StatusCode::MISDIRECTED_REQUEST,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::NotImplemented => "not-implemented",
            Self::BadRequest(_) => "bad-request",
            Self::Invalid(_) | Self::InvalidBody(_) => "invalid",
            Self::Unauthenticated => "unauthenticated",
            Self::CrossSite => "cross-site",
            Self::TokensDisabled => "tokens-disabled",
            Self::SessionRequired => "session-required",
            Self::NotFound(_) => "not-found",
            Self::Forge => "forge-unavailable",
            Self::Misdirected => "misdirected",
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let detail = match &self {
            Self::Invalid(errors) => Some(errors.to_string()),
            Self::InvalidBody(detail) => Some(detail.clone()),
            _ => None,
        };
        let body = ProblemResponse {
            kind: self.kind(),
            title: self.to_string(),
            status: status.as_u16(),
            detail,
        };
        let mut response = (status, axum::Json(body)).into_response();
        response.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/problem+json"),
        );
        response
    }
}

impl aide::OperationOutput for ApiError {
    type Inner = ();
}
