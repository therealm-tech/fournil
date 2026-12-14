//! Prints the API's `OpenAPI` document, which the web UI generates its types from.

use axum::body::Body;
use axum::http::Request;
use tower::ServiceExt;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let response = ui::router()
        .oneshot(Request::get("/openapi.json").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    println!("{}", serde_json::to_string_pretty(&document).unwrap());
}
