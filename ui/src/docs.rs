use aide::openapi::OpenApi;
use axum::Router;
use axum::response::Html;
use axum::routing::get;

/// Pinned: an unpinned CDN URL would change the page with no change to fournil.
const SCALAR: &str = "https://cdn.jsdelivr.net/npm/@scalar/api-reference@1.88.0";

/// The `OpenAPI` document at `/openapi.json`, and its reference rendered by Scalar at `/docs`.
pub fn routes(api: &OpenApi) -> Router {
    let document = serde_json::to_string(api).expect("an OpenAPI document serializes");
    let page = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>fournil API</title></head>\
         <body><script id=\"api-reference\" data-url=\"/openapi.json\"></script>\
         <script src=\"{SCALAR}\"></script></body></html>"
    );
    Router::new()
        .route(
            "/openapi.json",
            get(move || async move {
                (
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    document,
                )
            }),
        )
        .route("/docs", get(move || async move { Html(page) }))
}
