mod costs;
pub(crate) mod events;
mod messages;
mod milestones;
mod projects;
mod releases;
mod repositories;
pub(crate) mod runs;
mod session;
pub(crate) mod shared;
mod tickets;
mod tokens;
mod updates;

use aide::axum::ApiRouter;
use aide::openapi::{OpenApi, SecurityScheme, Tag};
use aide::transform::{TransformOpenApi, TransformOperation};
use axum::Router;
use axum::http::HeaderValue;
use axum::http::header::CACHE_CONTROL;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::auth::{SECURE_SESSION_COOKIE, SESSION_COOKIE};
use crate::state::AppState;

const TAG_SESSION: &str = "Session";
const TAG_TOKENS: &str = "Tokens";
const TAG_PROJECTS: &str = "Projects";
const TAG_REPOSITORIES: &str = "Repositories";
const TAG_MILESTONES: &str = "Milestones";
const TAG_TICKETS: &str = "Tickets";
const TAG_RUNS: &str = "Runs";
const TAG_MESSAGES: &str = "Messages";
const TAG_EVENTS: &str = "Events";
const TAG_COSTS: &str = "Costs";
const TAG_RELEASES: &str = "Releases";
const TAG_UPDATES: &str = "Updates";

const SCHEME_SESSION: &str = "session";
const SCHEME_BEARER: &str = "bearer";

/// The UI as the gate of `state` alone serves it, with no login flow and no CORS.
#[cfg(test)]
pub fn router(state: AppState) -> Router {
    crate::app::<crate::forge::tests::MockForge>(state, None, None)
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
        .merge(tokens::routes())
        .merge(projects::routes())
        .merge(repositories::routes())
        .merge(milestones::routes())
        .merge(tickets::routes())
        .merge(runs::routes())
        .merge(messages::routes())
        .merge(events::routes())
        .merge(costs::routes())
        .merge(releases::routes())
        .merge(updates::routes());
    let _documented = ApiRouter::<AppState>::new()
        .nest("/api/v1", routes.clone())
        .finish_api_with(&mut api, describe);
    (routes, api)
}

/// A read of data scoped to the repositories the caller can read on their forges, with a
/// session or an API token.
fn read(op: TransformOperation<'_>) -> TransformOperation<'_> {
    op.security_requirement(SCHEME_SESSION)
        .security_requirement(SCHEME_BEARER)
        .response_with::<401, axum::Json<crate::error::ProblemResponse>, _>(|r| {
            r.description("No session, or an API token that proves nothing.")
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
            "What fournil observed and did, read-only. Every collection answers only with the \
             repositories the caller can read on their forge, and a resource the caller cannot \
             read answers 404. Clients ignore fields they do not know: the API changes by \
             addition within `v1`. Costs are the engines' estimates at API prices.",
        )
        .security_scheme(
            SCHEME_SESSION,
            SecurityScheme::ApiKey {
                location: aide::openapi::ApiKeyLocation::Cookie,
                name: SECURE_SESSION_COOKIE.into(),
                description: Some(format!(
                    "Set by the login flow at `/auth/{{forgeId}}/login`, one identity per forge. \
                     Named `{SESSION_COOKIE}` when the UI is served over plain `http`."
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
                    "An API token from `POST /api/v1/tokens`, `fournil_` then its payload and \
                     signature. It proves the identities of the session that created it, and \
                     wins over a session cookie sent with it."
                        .into(),
                ),
                extensions: Default::default(),
            },
        );
    [
        tag(TAG_SESSION, "Who the caller is, and where to log in."),
        tag(
            TAG_TOKENS,
            "API tokens, for scripts, created from a browser session.",
        ),
        tag(TAG_PROJECTS, "The repositories fournil manages together."),
        tag(TAG_REPOSITORIES, "The repositories of every project."),
        tag(TAG_MILESTONES, "Milestones, each releasing a version."),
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
        tag(
            TAG_RELEASES,
            "Closed milestones on their way to a release, and published ones.",
        ),
        tag(TAG_UPDATES, "What changes, as it changes."),
    ]
    .into_iter()
    .fold(api, TransformOpenApi::tag)
}

#[cfg(test)]
mod tests;
