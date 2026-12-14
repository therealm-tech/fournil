//! Prints the API's `OpenAPI` document, which the web UI generates its types from.

fn main() {
    let document = serde_json::to_string_pretty(&ui::openapi()).expect("the document serializes");
    println!("{document}");
}
