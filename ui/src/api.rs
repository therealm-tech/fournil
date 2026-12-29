mod budgets;
mod connections;
mod costs;
pub(crate) mod events;
mod invitations;
mod members;
mod messages;
mod profiles;
mod projects;
mod providers;
mod quotas;
mod repositories;
pub(crate) mod runs;
mod session;
pub(crate) mod shared;
mod tickets;
mod tokens;
mod updates;
mod users;
mod webhooks;
mod workspaces;

#[cfg(test)]
pub(crate) use workspaces::tests as workspace_tests;

use aide::axum::ApiRouter;
use aide::openapi::{OpenApi, SecurityScheme, Tag};
use aide::transform::{TransformOpenApi, TransformOperation};
use std::sync::Arc;

use axum::Router;
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderValue};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::auth::{Auth, SECURE_SESSION_COOKIE, SESSION_COOKIE};
use crate::error::{ApiError, ProblemResponse};
use crate::state::AppState;

const TAG_SESSION: &str = "Session";
const TAG_USERS: &str = "Accounts";
const TAG_TOKENS: &str = "Tokens";
const TAG_PROJECTS: &str = "Projects";
const TAG_REPOSITORIES: &str = "Repositories";
const TAG_TICKETS: &str = "Tickets";
const TAG_RUNS: &str = "Runs";
const TAG_MESSAGES: &str = "Messages";
const TAG_EVENTS: &str = "Events";
const TAG_COSTS: &str = "Costs";
const TAG_UPDATES: &str = "Updates";
const TAG_WORKSPACES: &str = "Workspaces";
const TAG_MEMBERS: &str = "Members";
const TAG_FORGE_CONNECTIONS: &str = "Forge connections";
const TAG_MODEL_PROVIDERS: &str = "Model providers";
const TAG_PROFILES: &str = "Profiles";
const TAG_BUDGETS: &str = "Budgets";
const TAG_WEBHOOKS: &str = "Webhooks";

const SCHEME_SESSION: &str = "session";
const SCHEME_BEARER: &str = "bearer";

/// The UI as the gate of `state` alone serves it, with no CORS.
#[cfg(test)]
pub fn router(state: AppState) -> Router {
    crate::app(state, None)
}

/// The accounts, for a request from a page of the UI itself: what changes an account or hands
/// out a credential refuses every other page, allowed origins included.
///
/// # Errors
///
/// [`ApiError::CrossSite`] for any other page.
fn from_ui<'s>(state: &'s AppState, headers: &HeaderMap) -> Result<&'s Arc<Auth>, ApiError> {
    let auth = state.auth()?;
    if auth.site().same_origin(headers) {
        Ok(auth)
    } else {
        tracing::info!("refused a change to accounts from a page other than the UI's");
        Err(ApiError::CrossSite)
    }
}

const FROM_UI: &str = "`cross-site` for any page but the UI's own, allowed origins included.";
const VIEWER: &str = "`forbidden` for a viewer: what agents wrote is for members.";
const ADMIN: &str = "`forbidden` for an account that is no instance admin, `session-required` \
                     for an API token, `cross-site` for any page but the UI's own.";

/// Documents an error answer of the operation.
fn problem<'a, const N: u16>(
    op: TransformOperation<'a>,
    description: &str,
) -> TransformOperation<'a> {
    op.response_with::<N, axum::Json<ProblemResponse>, _>(|r| r.description(description))
}

/// The API under `/api/v1`, its routes passed through `wrap`, and its reference. No answer of
/// the API is stored by a browser or a shared cache: each is for its caller only, and may
/// change with what they may read.
pub fn surface(state: AppState, wrap: impl FnOnce(ApiRouter) -> ApiRouter) -> Router {
    let (routes, api) = documented();
    let routes = wrap(routes.with_state(state)).layer(SetResponseHeaderLayer::overriding(
        CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    ));
    Router::new()
        .nest_service("/api/v1", Router::from(routes))
        .merge(crate::docs::routes(&api))
}

/// The API's `OpenAPI` document, as `/openapi.json` serves it.
#[must_use]
pub fn openapi() -> OpenApi {
    documented().1
}

/// The routes under `/api/v1`, and the document describing them there.
fn documented() -> (ApiRouter<AppState>, OpenApi) {
    aide::generate::extract_schemas(true);
    let mut api = OpenApi::default();
    let routes = ApiRouter::new()
        .merge(session::routes())
        .merge(users::routes())
        .merge(quotas::routes())
        .merge(invitations::routes())
        .merge(tokens::routes())
        .merge(workspaces::routes())
        .merge(members::routes())
        .merge(connections::routes())
        .merge(providers::routes())
        .merge(profiles::routes())
        .merge(budgets::routes())
        .nest(
            "/workspaces/{workspaceSlug}",
            ApiRouter::new()
                .merge(projects::routes())
                .merge(repositories::routes())
                .merge(tickets::routes())
                .merge(runs::routes())
                .merge(messages::routes())
                .merge(events::routes())
                .merge(costs::routes())
                .merge(updates::routes())
                .merge(webhooks::routes()),
        );
    let _documented = ApiRouter::<AppState>::new()
        .nest("/api/v1", routes.clone())
        .finish_api_with(&mut api, describe);
    (routes, api)
}

/// A read, for a signed-in account with a session or an API token; in a workspace, for its
/// members.
fn read(op: TransformOperation<'_>) -> TransformOperation<'_> {
    op.security_requirement(SCHEME_SESSION)
        .security_requirement(SCHEME_BEARER)
        .response_with::<401, axum::Json<ProblemResponse>, _>(|r| {
            r.description("No session, or an API token that proves nothing.")
        })
        .response_with::<404, axum::Json<ProblemResponse>, _>(|r| {
            r.description(
                "`not-found`: nothing at this address the caller may read, such as a workspace \
                 they are not a member of.",
            )
        })
        .response_with::<503, axum::Json<ProblemResponse>, _>(|r| {
            r.description("`unavailable`: the accounts database did not answer.")
        })
}

#[allow(
    clippy::default_trait_access,
    reason = "the extensions' map type belongs to aide, which does not re-export it"
)]
fn describe(api: TransformOpenApi<'_>) -> TransformOpenApi<'_> {
    let tag = |name: &str, description: &str| Tag {
        name: name.into(),
        description: Some(description.into()),
        ..Tag::default()
    };
    let api = api
        .title("fournil")
        .version("1")
        .description(
            "What fournil observed and did, per workspace for its members, the workspaces \
             themselves, and the accounts. Clients ignore fields they do not know: the API \
             changes by addition within `v1`. Costs are the engines' estimates at API prices.",
        )
        .security_scheme(
            SCHEME_SESSION,
            SecurityScheme::ApiKey {
                location: aide::openapi::ApiKeyLocation::Cookie,
                name: SECURE_SESSION_COOKIE.into(),
                description: Some(format!(
                    "Set by `POST /api/v1/session`, or by the login flow of a provider at \
                     `/auth/{{providerId}}/login`. Named `{SESSION_COOKIE}` when the UI is served \
                     over plain `http`."
                )),
                extensions: Default::default(),
            },
        )
        .security_scheme(
            SCHEME_BEARER,
            SecurityScheme::Http {
                scheme: "bearer".into(),
                bearer_format: Some("fournil token".into()),
                description: Some(
                    "An API token from `POST /api/v1/tokens`: `fournil_` then 43 characters. It \
                     reads one workspace under its owner's role there, opens tickets in it when \
                     its owner let it, wins over a session cookie sent with it, and manages \
                     nothing."
                        .into(),
                ),
                extensions: Default::default(),
            },
        );
    [
        tag(TAG_SESSION, "Who the caller is, and signing in and out."),
        tag(
            TAG_USERS,
            "Accounts, their invitations, passwords, linked provider accounts and quotas.",
        ),
        tag(
            TAG_TOKENS,
            "API tokens, for scripts, managed from a browser session.",
        ),
        tag(
            TAG_WORKSPACES,
            "Where a team works: its repositories, members and settings.",
        ),
        tag(
            TAG_MEMBERS,
            "Who belongs to a workspace, with which role, and their invitations.",
        ),
        tag(
            TAG_FORGE_CONNECTIONS,
            "The credentials a workspace reaches its forges with, and what each forge says of \
             them.",
        ),
        tag(
            TAG_MODEL_PROVIDERS,
            "The accounts agents call models with, and the models each offers.",
        ),
        tag(
            TAG_PROFILES,
            "The model of each role, the attempts and the budget: the defaults, and the profiles \
             a ticket can take instead.",
        ),
        tag(
            TAG_BUDGETS,
            "What tickets may spend, in dollars, per ticket and per day, shared by the profiles \
             that pick one budget.",
        ),
        tag(TAG_WEBHOOKS, "The chats told of what needs a person in a workspace."),
        tag(TAG_PROJECTS, "The repositories whose tickets may depend on one another and whose agents share facts."),
        tag(
            TAG_REPOSITORIES,
            "The repositories attached to a workspace, and the settings of those it manages.",
        ),
        tag(
            TAG_TICKETS,
            "Issues fournil works on, and their pull requests.",
        ),
        tag(TAG_RUNS, "Agent runs, their costs and transcripts."),
        tag(
            TAG_MESSAGES,
            "What agents shared through the broker, and who read it.",
        ),
        tag(TAG_EVENTS, "fournil's event log: the history."),
        tag(TAG_COSTS, "What runs spent, summed."),
        tag(TAG_UPDATES, "What changes, as it changes."),
    ]
    .into_iter()
    .fold(api, TransformOpenApi::tag)
}

#[cfg(test)]
mod tests;
