use rmcp::model::CallToolRequestParams;
use serde_json::{Value, json};
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

const TICKETS: &str = "/api/v1/workspaces/acme/tickets";

/// Fournil's web UI, whose token reads the workspace `acme`.
async fn fournil() -> MockServer {
    let fournil = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/workspaces"))
        .and(header("authorization", "Bearer frn_test"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"slug": "acme"}])))
        .mount(&fournil)
        .await;
    fournil
}

fn server_at(address: &str) -> TicketServer {
    TicketServer {
        api: Api::new(address, Secret::new("frn_test")).unwrap(),
    }
}

async fn page(fournil: &MockServer, collection: &str, number: u32, total: u32, items: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/workspaces/acme/{collection}")))
        .and(query_param("page", number.to_string()))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"items": items, "total": total})),
        )
        .mount(fournil)
        .await;
}

fn repository(name: &str, projects: &[&str]) -> Value {
    json!({
        "id": format!("github.com:acme/{name}"),
        "url": format!("https://github.com/acme/{name}"),
        "projectIds": projects,
    })
}

fn cart() -> CreateTicketParams {
    CreateTicketParams {
        repository: "github.com:acme/shop".into(),
        title: "Add a cart".into(),
        description: "Users keep items for later.".into(),
        acceptance_criteria: vec!["an item added stays in the cart".into()],
        depends_on: vec!["github.com:acme/shop#12".into()],
    }
}

/// What `create_ticket` says when the API answers `answer`.
async fn created(answer: ResponseTemplate) -> Result<CreatedTicket, String> {
    let fournil = fournil().await;
    Mock::given(method("POST"))
        .and(path(TICKETS))
        .respond_with(answer)
        .expect(1)
        .mount(&fournil)
        .await;
    let answer = server_at(&fournil.uri())
        .create_ticket(Parameters(cart()))
        .await;
    answer.map(|json| json.0)
}

#[tokio::test]
async fn lists_each_project_with_the_repositories_it_shares() {
    let fournil = fournil().await;
    let projects = json!([{"id": "p1", "name": "Shop"}, {"id": "p2", "name": "Payments"}]);
    page(&fournil, "projects", 1, 2, projects).await;
    let both = repository("shop", &["p1", "p2"]);
    page(&fournil, "repositories", 1, 2, json!([both])).await;
    let billing = repository("billing", &["p2"]);
    page(&fournil, "repositories", 2, 2, json!([billing])).await;

    let listed = server_at(&fournil.uri()).list_projects().await;

    let shop = json!({"id": "github.com:acme/shop", "url": "https://github.com/acme/shop"});
    let billing =
        json!({"id": "github.com:acme/billing", "url": "https://github.com/acme/billing"});
    assert_eq!(
        serde_json::to_value(listed.unwrap().0).unwrap(),
        json!({"projects": [
            {"name": "Shop", "repositories": [shop]},
            {"name": "Payments", "repositories": [shop, billing]},
        ]})
    );
}

#[tokio::test]
async fn opens_the_ticket_through_the_api() {
    let fournil = fournil().await;
    let url = "https://github.com/acme/shop/issues/13";
    Mock::given(method("POST"))
        .and(path(TICKETS))
        .and(header("authorization", "Bearer frn_test"))
        .and(body_json(json!({
            "repositoryId": "github.com:acme/shop",
            "title": "Add a cart",
            "description": "Users keep items for later.",
            "acceptanceCriteria": ["an item added stays in the cart"],
            "dependsOn": ["github.com:acme/shop#12"],
        })))
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(json!({"id": "github.com:acme/shop#13", "url": url})),
        )
        .mount(&fournil)
        .await;

    let created = server_at(&fournil.uri())
        .create_ticket(Parameters(cart()))
        .await;

    assert_eq!(
        created.unwrap().0,
        CreatedTicket {
            id: "github.com:acme/shop#13".into(),
            url: url.into(),
        }
    );
}

#[tokio::test]
async fn relays_why_the_api_refused() {
    let problem = json!({
        "type": "invalid",
        "title": "the request is invalid",
        "detail": "dependsOn: github.com:acme/shop#12 does not exist",
    });

    let refused = created(ResponseTemplate::new(422).set_body_json(problem)).await;

    assert_eq!(
        refused,
        Err("the request is invalid: dependsOn: github.com:acme/shop#12 does not exist".to_owned())
    );
}

#[tokio::test]
async fn says_the_issue_may_be_there_when_the_answer_is_not_fournils() {
    let answers = [
        ResponseTemplate::new(504).set_body_string("<html>Gateway Timeout</html>"),
        ResponseTemplate::new(502)
            .set_body_json(json!({"type": "about:blank", "title": "Bad Gateway"})),
        ResponseTemplate::new(408),
        ResponseTemplate::new(201).set_body_string("cut"),
    ];

    for answer in answers {
        let lost = created(answer).await;

        assert!(
            matches!(&lost, Err(e) if e.contains("may have been opened")),
            "{lost:?}"
        );
    }
}

#[tokio::test]
async fn never_sends_the_token_after_a_redirect() {
    let elsewhere = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&elsewhere)
        .await;

    let refused =
        created(ResponseTemplate::new(307).insert_header("location", elsewhere.uri())).await;

    assert!(
        matches!(&refused, Err(e) if e.contains("307")),
        "{refused:?}"
    );
}

#[test]
fn takes_no_address_that_sends_the_token_in_the_clear() {
    let refused = [
        "http://fournil.acme.example",
        "http://10.0.0.1:7070",
        "http://localhost.evil.example",
    ];
    let taken = [
        "https://fournil.acme.example",
        "http://localhost:7070",
        "http://127.0.0.1:7070",
        "http://[::1]:7070",
    ];

    for address in refused {
        let api = Api::new(address, Secret::new("frn_test"));
        assert!(matches!(api, Err(AddressError::Clear(_))), "{address}");
    }
    for address in taken {
        let api = Api::new(address, Secret::new("frn_test"));
        assert!(api.is_ok(), "{address}: {api:?}");
    }
}

#[test]
fn never_prints_the_token() {
    let server = server_at("https://fournil.acme.example");

    let printed = format!("{server:?}");

    assert!(!printed.contains("frn_test"), "{printed}");
}

#[test]
fn refuses_an_empty_token_file() {
    let dir = tempfile::tempdir().unwrap();
    let token_file = dir.path().join("token");
    std::fs::write(&token_file, "\n").unwrap();
    let args = Args {
        url: "https://fournil.acme.example".into(),
        token_file,
    };

    let refused = server(&args);

    assert!(
        matches!(refused, Err(ServeError::NoToken(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn gives_a_client_the_guide_and_the_two_tools() {
    let (client_end, server_end) = tokio::io::duplex(1 << 16);
    let serving = tokio::spawn(async move {
        let server = server_at("https://fournil.acme.example");
        server.serve(server_end).await.unwrap().waiting().await
    });

    let client = ().serve(client_end).await.unwrap();

    let guide = client.peer_info().unwrap().instructions.clone().unwrap();
    assert!(guide.starts_with("# Writing Fournil tickets"), "{guide}");
    let tools = client.list_all_tools().await.unwrap();
    let mut names: Vec<_> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    names.sort_unstable();
    assert_eq!(names, ["create_ticket", "list_projects"]);
    client.cancel().await.unwrap();
    serving.await.unwrap().unwrap();
}

#[tokio::test]
async fn reports_a_refusal_as_a_tool_error_the_agent_reads() {
    let fournil = MockServer::start().await;
    let problem = json!({"type": "session-required", "title": "sign in first"});
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(401).set_body_json(problem))
        .mount(&fournil)
        .await;
    let (client_end, server_end) = tokio::io::duplex(1 << 16);
    let server = server_at(&fournil.uri());
    let serving =
        tokio::spawn(async move { server.serve(server_end).await.unwrap().waiting().await });
    let client = ().serve(client_end).await.unwrap();

    let answer = client
        .call_tool(CallToolRequestParams::new("list_projects"))
        .await
        .unwrap();

    assert_eq!(answer.is_error, Some(true));
    let said = serde_json::to_string(&answer.content).unwrap();
    assert!(said.contains("sign in first"), "{said}");
    client.cancel().await.unwrap();
    serving.await.unwrap().unwrap();
}
