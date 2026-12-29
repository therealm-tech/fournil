//! What each user may use over the workspaces they created: the instance's quotas, and the
//! exceptions its admins set.

#[cfg(test)]
mod tests;

use std::num::NonZeroU32;

use aide::axum::ApiRouter;
use aide::axum::routing::{get_with, put_with};
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use store_postgres::quotas::QuotaException;
use uuid::Uuid;
use validator::{Validate, ValidationError};

use super::shared::{Page, PageQuery, body};
use super::users::UserPath;
use super::{ADMIN, SCHEME_SESSION, TAG_USERS, from_ui, problem};
use crate::access::InstanceAdmin;
use crate::error::ApiError;
use crate::state::AppState;

/// The quotas of a user with no exception, from the instance's configuration.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DefaultQuotasResponse {
    /// The most runs at once, over all the workspaces the user created.
    pub concurrent_runs: u32,
    /// The longest a run lasts before it is stopped.
    pub run_minutes: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuotaExceptionResponse {
    pub user_id: String,
    /// `null` for the instance's own.
    pub concurrent_runs: Option<u32>,
    /// `null` for the instance's own.
    pub run_minutes: Option<u32>,
}

impl QuotaExceptionResponse {
    fn new(user: Uuid, exception: QuotaException) -> Self {
        Self {
            user_id: user.to_string(),
            concurrent_runs: exception.concurrent_runs.map(NonZeroU32::get),
            run_minutes: exception.run_minutes.map(NonZeroU32::get),
        }
    }
}

fn sets_something(request: &ReplaceQuotaExceptionRequest) -> Result<(), ValidationError> {
    if request.concurrent_runs.or(request.run_minutes).is_some() {
        Ok(())
    } else {
        Err(ValidationError::new("quota")
            .with_message("set the runs at once, the minutes of a run, or both".into()))
    }
}

/// A user's exception, replaced whole: at least one quota.
#[derive(Debug, Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[validate(schema(function = sets_something))]
pub struct ReplaceQuotaExceptionRequest {
    /// The instance's own when absent.
    #[validate(range(min = 1, max = 10_000))]
    pub concurrent_runs: Option<u32>,
    /// The instance's own when absent. A year at most.
    #[validate(range(min = 1, max = 525_600))]
    pub run_minutes: Option<u32>,
}

async fn default_quotas(
    State(state): State<AppState>,
    InstanceAdmin(_): InstanceAdmin,
) -> Json<DefaultQuotasResponse> {
    let quotas = &state.config().quotas;
    Json(DefaultQuotasResponse {
        concurrent_runs: quotas.concurrent_runs.get(),
        run_minutes: quotas.run_duration.as_secs() / 60,
    })
}

async fn quota_exceptions(
    State(state): State<AppState>,
    InstanceAdmin(_): InstanceAdmin,
    Query(page): Query<PageQuery>,
) -> Result<Json<Page<QuotaExceptionResponse>>, ApiError> {
    page.validate()?;
    let quotas = state.auth()?.accounts().quotas();
    let exceptions = quotas.exceptions(page.window()).await?;
    Ok(Json(page.answer(exceptions, |(user, exception)| {
        QuotaExceptionResponse::new(user, exception)
    })))
}

async fn replace_quota_exception(
    State(state): State<AppState>,
    InstanceAdmin(caller): InstanceAdmin,
    Path(path): Path<UserPath>,
    headers: HeaderMap,
    request: Result<Json<ReplaceQuotaExceptionRequest>, JsonRejection>,
) -> Result<Json<QuotaExceptionResponse>, ApiError> {
    let auth = from_ui(&state, &headers)?;
    let request = body(request)?;
    let exception = QuotaException {
        concurrent_runs: request.concurrent_runs.and_then(NonZeroU32::new),
        run_minutes: request.run_minutes.and_then(NonZeroU32::new),
    };
    let quotas = auth.accounts().quotas();
    if !quotas.set_exception(path.user_id, exception).await? {
        return Err(ApiError::NotFound(format!("user {}", path.user_id)));
    }
    tracing::info!(
        user = %caller.user.id,
        target = %path.user_id,
        concurrent_runs = request.concurrent_runs,
        run_minutes = request.run_minutes,
        "set an account's quota exception"
    );
    Ok(Json(QuotaExceptionResponse::new(path.user_id, exception)))
}

async fn delete_quota_exception(
    State(state): State<AppState>,
    InstanceAdmin(caller): InstanceAdmin,
    Path(path): Path<UserPath>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let auth = from_ui(&state, &headers)?;
    let quotas = auth.accounts().quotas();
    quotas.delete_exception(path.user_id).await?;
    tracing::info!(user = %caller.user.id, target = %path.user_id, "deleted an account's quota exception");
    Ok(StatusCode::NO_CONTENT)
}

pub fn routes() -> ApiRouter<AppState> {
    ApiRouter::new()
        .api_route(
            "/default-quotas",
            get_with(default_quotas, |op| {
                problem::<403>(
                    op.tag(TAG_USERS)
                        .summary("Read the instance's quotas")
                        .description("They come from the instance's configuration.")
                        .security_requirement(SCHEME_SESSION),
                    ADMIN,
                )
            }),
        )
        .api_route(
            "/quota-exceptions",
            get_with(quota_exceptions, |op| {
                problem::<403>(
                    op.tag(TAG_USERS)
                        .summary("List the quota exceptions")
                        .security_requirement(SCHEME_SESSION),
                    ADMIN,
                )
            }),
        )
        .api_route(
            "/quota-exceptions/{userId}",
            put_with(replace_quota_exception, |op| {
                let op = op
                    .tag(TAG_USERS)
                    .summary("Set an account's quota exception")
                    .description(
                        "Replaces the whole exception: a quota left out follows the instance's. \
                         Fewer runs at once stop none of those going.",
                    )
                    .security_requirement(SCHEME_SESSION);
                let op = problem::<403>(op, ADMIN);
                let op = problem::<404>(op, "No such account.");
                problem::<422>(op, "`invalid`: no quota, or one out of range.")
            })
            .delete_with(delete_quota_exception, |op| {
                let op = op
                    .tag(TAG_USERS)
                    .summary("Delete an account's quota exception")
                    .description(
                        "The account follows the instance's quotas again. Answers 204 when it \
                         had no exception.",
                    )
                    .security_requirement(SCHEME_SESSION)
                    .response::<204, ()>();
                problem::<403>(op, ADMIN)
            }),
        )
}
