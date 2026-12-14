use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use super::router;

async fn get(uri: &str) -> (StatusCode, Option<String>, serde_json::Value) {
    let response = router()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_owned());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, content_type, body)
}

#[tokio::test]
async fn documents_every_resource_under_the_versioned_prefix() {
    let uri = "/openapi.json";

    let (status, _, document) = get(uri).await;

    assert_eq!(status, StatusCode::OK);
    let mut paths: Vec<_> = document["paths"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    paths.sort();
    assert_eq!(
        paths,
        [
            "/api/v1/costs",
            "/api/v1/events",
            "/api/v1/messages",
            "/api/v1/projects",
            "/api/v1/projects/{projectName}",
            "/api/v1/projects/{projectName}/milestones",
            "/api/v1/projects/{projectName}/milestones/{milestoneTitle}",
            "/api/v1/releases",
            "/api/v1/repositories",
            "/api/v1/repositories/{repositoryId}",
            "/api/v1/runs",
            "/api/v1/runs/{runId}",
            "/api/v1/runs/{runId}/transcript",
            "/api/v1/session",
            "/api/v1/tickets",
            "/api/v1/tickets/{ticketId}",
            "/api/v1/updates",
        ]
    );
}

#[tokio::test]
async fn tags_every_operation() {
    let uri = "/openapi.json";

    let (_, _, document) = get(uri).await;

    for (path, item) in document["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            assert!(
                operation["tags"].as_array().is_some_and(|t| !t.is_empty()),
                "{method} {path} has no tag"
            );
        }
    }
}

#[tokio::test]
async fn documents_the_update_stream_as_server_sent_events() {
    let uri = "/openapi.json";

    let (_, _, document) = get(uri).await;

    let content = &document["paths"]["/api/v1/updates"]["get"]["responses"]["200"]["content"];
    assert!(content.get("text/event-stream").is_some(), "{content}");
}

#[tokio::test]
async fn answers_a_declared_operation_with_a_problem() {
    let uri = "/api/v1/tickets?state=running";

    let (status, content_type, body) = get(uri).await;

    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(content_type.as_deref(), Some("application/problem+json"));
    assert_eq!(body["type"], "not-implemented");
}

#[tokio::test]
async fn refuses_a_page_larger_than_the_maximum() {
    let uri = "/api/v1/runs?perPage=1000";

    let (status, _, body) = get(uri).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["type"], "invalid");
}

#[tokio::test]
async fn takes_a_percent_encoded_repository_id_as_one_segment() {
    let uri = "/api/v1/repositories/corp%3Aplatform%2Flibs%2Fauth";

    let (status, _, _) = get(uri).await;

    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn serves_the_reference_page() {
    let uri = "/docs";

    let response = router()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}
