use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use schemars::JsonSchema;
use serde::Serialize;
use store_postgres::limits::CountError;

use crate::auth::limiter::CreationError;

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
    #[error("sign in first")]
    Unauthenticated,
    /// Signed in, without the role the operation needs.
    #[error("your account may not do this")]
    Forbidden,
    #[error("wrong email or password")]
    WrongCredentials,
    #[error("too many failed logins: try again later")]
    TooManyAttempts(jiff::SignedDuration),
    #[error("too many credential checks: try again later")]
    TooManyChecks(jiff::SignedDuration),
    #[error("too many tickets opened: try again later")]
    TooManyTickets(jiff::SignedDuration),
    /// An invitation or a reset link unknown, used or expired.
    #[error("this link no longer works")]
    InvalidLink,
    #[error("an account already has this email")]
    EmailTaken,
    #[error("the account would have no way left to sign in")]
    LastSignInMethod,
    /// A change to the session from a page of another site.
    #[error("refused a request from another site")]
    CrossSite,
    /// An API token asked to manage accounts or credentials, which takes a browser session.
    #[error("sign in from a browser to do this")]
    SessionRequired,
    /// An API token its owner did not let create tickets.
    #[error("this API token only reads")]
    TokenReadsOnly,
    #[error("the database did not answer")]
    Unavailable,
    /// Also what a resource the caller may not read answers, so that its existence stays
    /// hidden.
    #[error("{0} not found")]
    NotFound(String),
    #[error("the forge did not answer")]
    Forge,
    #[error("the forge refused the workspace's connection: nothing was opened")]
    ForgeRefused,
    #[error("no publisher took the ticket in time: nothing was opened, try again later")]
    PublisherAway,
    #[error("the forge did not confirm: look there for the issue before you ask again")]
    Unconfirmed,
    /// A workspace reached by a slug it no longer has: the same address under its current one.
    #[error("the workspace moved")]
    Moved(String),
    #[error("another workspace has, or had, this slug")]
    SlugTaken,
    #[error("the workspace would have no owner left")]
    LastOwner,
    /// The repository's path. Never which workspace manages it.
    #[error("another workspace manages this repository")]
    HeldElsewhere(String),
    /// The repository's path.
    #[error("the workspace has this repository already, for another usage")]
    OtherUsage(String),
    /// The path of the repository it runs on.
    #[error("a run is in progress")]
    RunInProgress(String),
    #[error("the default project cannot be deleted")]
    DefaultProject,
    /// The operator set no `model_providers.public_key_file`.
    #[error("the operator has set no key for credentials")]
    NoCredentialsKey,
    #[error("another one of the workspace has this name")]
    NameTaken,
    /// What uses it, by name: `defaults`, or a profile's name.
    #[error("the defaults or a profile use this provider")]
    ProviderInUse(Vec<String>),
    /// What picks it, by name: `defaults`, or a profile's name.
    #[error("the defaults or a profile use this budget")]
    BudgetInUse(Vec<String>),
    /// The profiles with a budget a change would leave on a model with no price, by name.
    #[error("profiles with a budget would follow a model with no price")]
    UnpricedProfiles(Vec<String>),
    /// A stored credential that no configured key opens.
    #[error("the stored credential does not open with the current key: enter it again")]
    CredentialUnreadable,
    #[error("the model provider did not answer")]
    ProviderUnavailable,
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

impl From<CountError> for ApiError {
    /// What refuses a check of a credential, or keeps the UI from counting it.
    fn from(error: CountError) -> Self {
        match error {
            CountError::Full(wait) => Self::TooManyChecks(wait),
            CountError::Store(error) => error.into(),
        }
    }
}

impl From<CreationError> for ApiError {
    fn from(CreationError(error): CreationError) -> Self {
        match error {
            CountError::Full(wait) => Self::TooManyTickets(wait),
            CountError::Store(error) => error.into(),
        }
    }
}

impl ApiError {
    fn status(&self) -> StatusCode {
        match self {
            Self::NotImplemented => StatusCode::NOT_IMPLEMENTED,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Invalid(_) | Self::InvalidBody(_) | Self::InvalidLink => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::Unauthenticated | Self::WrongCredentials => StatusCode::UNAUTHORIZED,
            Self::Forbidden | Self::CrossSite | Self::SessionRequired | Self::TokenReadsOnly => {
                StatusCode::FORBIDDEN
            }
            Self::TooManyAttempts(_) | Self::TooManyChecks(_) | Self::TooManyTickets(_) => {
                StatusCode::TOO_MANY_REQUESTS
            }
            Self::EmailTaken
            | Self::LastSignInMethod
            | Self::SlugTaken
            | Self::LastOwner
            | Self::HeldElsewhere(_)
            | Self::OtherUsage(_)
            | Self::RunInProgress(_)
            | Self::DefaultProject
            | Self::NoCredentialsKey
            | Self::NameTaken
            | Self::ProviderInUse(_)
            | Self::BudgetInUse(_)
            | Self::UnpricedProfiles(_)
            | Self::CredentialUnreadable
            | Self::ForgeRefused => StatusCode::CONFLICT,
            Self::Moved(_) => StatusCode::PERMANENT_REDIRECT,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Forge | Self::ProviderUnavailable => StatusCode::BAD_GATEWAY,
            Self::Unavailable | Self::PublisherAway => StatusCode::SERVICE_UNAVAILABLE,
            Self::Unconfirmed => StatusCode::GATEWAY_TIMEOUT,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::NotImplemented => "not-implemented",
            Self::BadRequest(_) => "bad-request",
            Self::Invalid(_) | Self::InvalidBody(_) => "invalid",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::WrongCredentials => "wrong-credentials",
            Self::TooManyAttempts(_) => "too-many-attempts",
            Self::TooManyChecks(_) => "too-many-checks",
            Self::TooManyTickets(_) => "too-many-tickets",
            Self::TokenReadsOnly => "token-reads-only",
            Self::ForgeRefused => "forge-refused",
            Self::PublisherAway => "publisher-unavailable",
            Self::Unconfirmed => "ticket-unconfirmed",
            Self::InvalidLink => "invalid-link",
            Self::EmailTaken => "email-taken",
            Self::LastSignInMethod => "last-sign-in-method",
            Self::CrossSite => "cross-site",
            Self::SessionRequired => "session-required",
            Self::NotFound(_) => "not-found",
            Self::Forge => "forge-unavailable",
            Self::Unavailable => "unavailable",
            Self::Moved(_) => "moved",
            Self::SlugTaken => "slug-taken",
            Self::LastOwner => "last-owner",
            Self::HeldElsewhere(_) => "held-elsewhere",
            Self::OtherUsage(_) => "other-usage",
            Self::RunInProgress(_) => "run-in-progress",
            Self::DefaultProject => "default-project",
            Self::NoCredentialsKey => "no-credentials-key",
            Self::NameTaken => "name-taken",
            Self::ProviderInUse(_) => "provider-in-use",
            Self::BudgetInUse(_) => "budget-in-use",
            Self::UnpricedProfiles(_) => "unpriced-profiles",
            Self::CredentialUnreadable => "credential-unreadable",
            Self::ProviderUnavailable => "provider-unavailable",
        }
    }
}

impl ApiError {
    /// 422 for the one field `field` of the body, saying why.
    pub fn field(field: &'static str, message: impl Into<String>) -> Self {
        let mut errors = validator::ValidationErrors::new();
        errors.add(
            field,
            validator::ValidationError::new("invalid").with_message(message.into().into()),
        );
        Self::Invalid(errors)
    }

    fn detail(&self) -> Option<String> {
        match self {
            Self::Invalid(errors) => {
                let mut errors = errors.clone();
                drop_values(&mut errors);
                Some(errors.to_string())
            }
            Self::InvalidBody(detail)
            | Self::HeldElsewhere(detail)
            | Self::OtherUsage(detail)
            | Self::RunInProgress(detail) => Some(detail.clone()),
            Self::ProviderInUse(names)
            | Self::BudgetInUse(names)
            | Self::UnpricedProfiles(names)
                if !names.is_empty() =>
            {
                Some(names.join(", "))
            }
            _ => None,
        }
    }
}

/// Takes out the values the errors refused, which a rule with no message of its own would
/// print: a refused password or key never comes back in an answer.
fn drop_values(errors: &mut validator::ValidationErrors) {
    for kind in errors.errors_mut().values_mut() {
        match kind {
            validator::ValidationErrorsKind::Field(list) => {
                for error in list {
                    error.params.remove("value");
                }
            }
            validator::ValidationErrorsKind::Struct(inner) => drop_values(inner),
            validator::ValidationErrorsKind::List(items) => {
                for inner in items.values_mut() {
                    drop_values(inner);
                }
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let detail = self.detail();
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
        if let Self::Moved(location) = &self
            && let Ok(value) = axum::http::HeaderValue::from_str(location)
        {
            response
                .headers_mut()
                .insert(axum::http::header::LOCATION, value);
        }
        if let Self::TooManyAttempts(wait)
        | Self::TooManyChecks(wait)
        | Self::TooManyTickets(wait) = &self
        {
            let seconds = wait.as_secs().max(1).to_string();
            if let Ok(value) = axum::http::HeaderValue::from_str(&seconds) {
                response
                    .headers_mut()
                    .insert(axum::http::header::RETRY_AFTER, value);
            }
        }
        response
    }
}

impl From<store_postgres::accounts::StoreError> for ApiError {
    fn from(error: store_postgres::accounts::StoreError) -> Self {
        tracing::warn!(%error, "the accounts database failed");
        Self::Unavailable
    }
}

impl From<store_postgres::workspaces::SlugError> for ApiError {
    fn from(error: store_postgres::workspaces::SlugError) -> Self {
        match error {
            store_postgres::workspaces::SlugError::Taken => Self::SlugTaken,
            store_postgres::workspaces::SlugError::Store(error) => error.into(),
        }
    }
}

impl From<store_postgres::workspaces::MemberError> for ApiError {
    fn from(error: store_postgres::workspaces::MemberError) -> Self {
        match error {
            store_postgres::workspaces::MemberError::LastOwner => Self::LastOwner,
            store_postgres::workspaces::MemberError::Forbidden => Self::Forbidden,
            store_postgres::workspaces::MemberError::NotMember => Self::NotFound("member".into()),
            store_postgres::workspaces::MemberError::Store(error) => error.into(),
        }
    }
}

impl From<store_postgres::repositories::AttachError> for ApiError {
    fn from(error: store_postgres::repositories::AttachError) -> Self {
        use store_postgres::repositories::AttachError;
        match error {
            AttachError::UnknownConnection => Self::NotFound("forge connection".into()),
            AttachError::Unreachable(_)
            | AttachError::NotAdministered(_)
            | AttachError::TooMany => Self::field("paths", error.to_string()),
            AttachError::HeldElsewhere(path) => Self::HeldElsewhere(path),
            AttachError::OtherUsage(path) => Self::OtherUsage(path),
            AttachError::Store(error) => error.into(),
        }
    }
}

impl From<store_postgres::projects::ProjectError> for ApiError {
    fn from(error: store_postgres::projects::ProjectError) -> Self {
        use store_postgres::projects::ProjectError;
        match error {
            ProjectError::NameTaken => Self::NameTaken,
            ProjectError::TooMany => Self::field("name", error.to_string()),
            ProjectError::Default => Self::DefaultProject,
            ProjectError::RunInProgress(path) => Self::RunInProgress(path),
            ProjectError::UnknownProject => Self::NotFound("project".into()),
            ProjectError::UnknownRepository => Self::NotFound("repository".into()),
            ProjectError::Store(error) => error.into(),
        }
    }
}

impl aide::OperationOutput for ApiError {
    type Inner = ();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_refused_value_out_of_the_detail() {
        let mut refused = validator::ValidationError::new("length");
        refused.add_param("max".into(), &4096);
        refused.add_param("value".into(), &"hunter2-secret");
        let mut errors = validator::ValidationErrors::new();
        errors.add("password", refused);

        let detail = ApiError::Invalid(errors).detail().unwrap();

        assert!(detail.starts_with("password: "), "{detail}");
        assert!(!detail.contains("hunter2"), "the detail echoes the value");
    }
}
