use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use store_postgres::artifacts::PgArtifactStore;
use tower::ServiceExt;

use super::{Asset, routes_with};

static BUILT: &[Asset] = &[
    Asset {
        path: "/index.html",
        content_type: "text/html; charset=utf-8",
        body: b"<!doctype html><title>index</title>",
    },
    Asset {
        path: "/assets/index-abc123.js",
        content_type: "text/javascript; charset=utf-8",
        body: b"console.log(1)",
    },
    Asset {
        path: "/favicon.svg",
        content_type: "image/svg+xml",
        body: b"<svg/>",
    },
];

async fn call(router: Router, method: Method, uri: &str) -> (StatusCode, HeaderMap, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn get(uri: &str) -> (StatusCode, HeaderMap, String) {
    call(routes_with(BUILT), Method::GET, uri).await
}

#[tokio::test]
async fn serves_the_index_for_a_client_side_route() {
    let (status, headers, body) = get("/runs/0193b7f3").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(body, "<!doctype html><title>index</title>");
}

#[tokio::test]
async fn never_lets_a_browser_reuse_the_index_without_asking() {
    let (_, headers, _) = get("/").await;

    assert_eq!(headers["cache-control"], "no-cache");
}

#[tokio::test]
async fn sends_the_content_security_policy_with_the_index() {
    let (_, headers, _) = get("/").await;

    let policy = headers["content-security-policy"].to_str().unwrap();
    assert!(policy.starts_with("default-src 'self';"), "{policy}");
    assert!(!policy.contains("unsafe-inline"), "{policy}");
}

#[tokio::test]
async fn lets_a_browser_keep_a_hashed_asset_for_a_year() {
    let (status, headers, body) = get("/assets/index-abc123.js").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/javascript; charset=utf-8");
    assert_eq!(
        headers["cache-control"],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(body, "console.log(1)");
}

#[tokio::test]
async fn revalidates_an_asset_whose_name_carries_no_hash() {
    let (status, headers, _) = get("/favicon.svg").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["cache-control"], "no-cache");
}

#[tokio::test]
async fn answers_a_missing_hashed_asset_with_not_found_rather_than_the_index() {
    let (status, _, body) = get("/assets/index-gone.js").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, "not found\n");
}

#[tokio::test]
async fn answers_an_unknown_api_path_with_a_problem() {
    let (status, headers, body) = get("/api/v1/nothing").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(headers["content-type"], "application/problem+json");
    let problem: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(problem["type"], "not-found");
}

#[tokio::test]
async fn refuses_a_write_to_a_page() {
    let (status, _, _) = call(routes_with(BUILT), Method::POST, "/runs").await;

    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn says_the_ui_is_not_built_when_the_binary_has_no_assets() {
    let (status, headers, body) = call(routes_with(&[]), Method::GET, "/runs").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/html; charset=utf-8");
    assert!(body.contains("UI not built"), "{body}");
}

#[tokio::test]
async fn leaves_the_api_routes_to_the_api() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::state::AppState::new(
        crate::testing::config(dir.path()),
        crate::access::Gate::As(None),
        PgArtifactStore::new(store_postgres::testing::unreachable()),
        crate::models::Models::none(),
        tokio_util::sync::CancellationToken::new(),
    );

    let response = crate::api::router(state)
        .oneshot(
            Request::get("/openapi.json")
                .header("host", "localhost:8080")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.headers()["content-type"], "application/json");
}
