use domain::ports::forge::MockTickets;
use domain::ticket::Milestone;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;

fn config() -> OperatorConfig {
    serde_json::from_value(json!({
        "forges": {
            "github": {"kind": "github", "app_id": 1, "private_key_file": "/run/secrets/app.pem"},
            "corp": {"kind": "gitlab", "url": "https://gitlab.corp.example", "token_file": "/run/secrets/gitlab"},
        },
        "projects": [
            {
                "name": "shop",
                "repositories": [
                    {"forge": "github", "path": "acme/shop"},
                    {"forge": "corp", "path": "platform/auth"},
                ],
            },
            {"name": "blog", "repositories": [{"forge": "github", "path": "acme/blog"}]},
        ],
        "roles": {
            "spec_check": {"model": "claude-haiku-5-5"},
            "author": {"model": "claude-opus-5-5"},
            "reviewer": {"model": "claude-opus-5-5"},
        },
        "budgets": {"per_ticket": 10.0},
        "state_dir": "/var/lib/fournil",
        "database": {"url": "postgres://fournil@localhost/fournil"},
    }))
    .unwrap()
}

fn server(tickets: MockTickets) -> TicketServer<MockTickets> {
    TicketServer::new(tickets, &config())
}

fn ticket(forge: &str, path: &str, issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new(forge, path),
        issue: IssueNumber(issue),
    }
}

fn dependency(forge: &str, path: &str, issue: u64) -> TicketRef {
    TicketRef {
        forge: forge.into(),
        path: path.into(),
        issue,
    }
}

fn cart() -> CreateTicketParams {
    CreateTicketParams {
        forge: "github".into(),
        path: "acme/shop".into(),
        title: "Add a cart".into(),
        description: "Users keep items for later.".into(),
        acceptance_criteria: vec!["an item added stays in the cart".into()],
        milestone: "1.2.0".into(),
        depends_on: vec![
            dependency("github", "acme/shop", 12),
            dependency("corp", "platform/auth", 3),
        ],
    }
}

fn milestone(title: &str, open: bool) -> Milestone {
    Milestone {
        id: 1,
        title: title.into(),
        open,
        open_issues: 2,
        closed_issues: 5,
    }
}

/// A forge whose `acme/shop` has the open milestone `1.2.0` and a closed `1.1.0`, and whose
/// dependencies all answer `status`.
fn forge(status: DependencyStatus) -> MockTickets {
    let mut tickets = MockTickets::new();
    tickets.expect_milestones().returning(|_| {
        Box::pin(async { Ok(vec![milestone("1.1.0", false), milestone("1.2.0", true)]) })
    });
    tickets
        .expect_dependency()
        .returning(move |_| Box::pin(async move { Ok(status) }));
    tickets
}

fn never_creating(mut tickets: MockTickets) -> MockTickets {
    tickets.expect_create().never();
    tickets
}

async fn create(tickets: MockTickets, params: CreateTicketParams) -> Result<CreatedTicket, String> {
    server(tickets)
        .create_ticket(Parameters(params))
        .await
        .map(|json| json.0)
}

#[tokio::test]
async fn lists_the_projects_and_their_repositories() {
    let server = server(MockTickets::new());

    let projects = server.list_projects().await.0;

    assert_eq!(
        serde_json::to_value(projects).unwrap(),
        json!({"projects": [
            {"name": "shop", "repositories": [
                {"forge": "github", "path": "acme/shop"},
                {"forge": "corp", "path": "platform/auth"},
            ]},
            {"name": "blog", "repositories": [{"forge": "github", "path": "acme/blog"}]},
        ]})
    );
}

#[tokio::test]
async fn lists_only_the_open_milestones_of_a_repository() {
    let server = server(forge(DependencyStatus::Open));
    let params = RepositoryParams {
        forge: "github".into(),
        path: "acme/shop".into(),
    };

    let milestones = server.list_milestones(Parameters(params)).await;

    assert_eq!(
        milestones.map(|json| json.0),
        Ok(MilestoneList {
            milestones: vec![MilestoneView {
                title: "1.2.0".into(),
                open_issues: 2,
                closed_issues: 5,
            }]
        })
    );
}

#[tokio::test]
async fn refuses_to_list_the_milestones_of_a_repository_it_does_not_manage() {
    let mut tickets = MockTickets::new();
    tickets.expect_milestones().never();
    let params = RepositoryParams {
        forge: "github".into(),
        path: "acme/secret".into(),
    };

    let milestones = server(tickets).list_milestones(Parameters(params)).await;

    assert_eq!(
        milestones.map(|json| json.0),
        Err("github:acme/secret is not a repository fournil manages: call `list_projects`".into())
    );
}

#[tokio::test]
async fn opens_the_issue_and_links_it() {
    let mut tickets = forge(DependencyStatus::Open);
    let expected = TicketDraft {
        repo: RepoRef::new("github", "acme/shop"),
        title: "Add a cart".into(),
        description: "Users keep items for later.".into(),
        acceptance_criteria: vec!["an item added stays in the cart".into()],
        milestone: "1.2.0".into(),
        depends_on: vec![
            ticket("github", "acme/shop", 12),
            ticket("corp", "platform/auth", 3),
        ],
    };
    tickets
        .expect_create()
        .withf(move |draft| *draft == expected)
        .times(1)
        .returning(|_| Box::pin(async { Ok(ticket("github", "acme/shop", 43)) }));

    let created = create(tickets, cart()).await;

    assert_eq!(
        created,
        Ok(CreatedTicket {
            forge: "github".into(),
            path: "acme/shop".into(),
            issue: 43,
            url: Some("https://github.com/acme/shop/issues/43".into()),
        })
    );
}

#[tokio::test]
async fn refuses_a_ticket_in_a_repository_it_does_not_manage() {
    let params = CreateTicketParams {
        path: "acme/secret".into(),
        ..cart()
    };

    let created = create(never_creating(MockTickets::new()), params).await;

    assert_eq!(
        created,
        Err("github:acme/secret is not a repository fournil manages: call `list_projects`".into())
    );
}

#[tokio::test]
async fn refuses_a_ticket_without_acceptance_criteria() {
    let params = CreateTicketParams {
        acceptance_criteria: vec!["  ".into()],
        ..cart()
    };

    let created = create(never_creating(MockTickets::new()), params).await;

    assert_eq!(created, Err("the ticket has no acceptance criteria".into()));
}

#[tokio::test]
async fn refuses_a_dependency_outside_the_tickets_project() {
    let params = CreateTicketParams {
        depends_on: vec![dependency("github", "acme/blog", 7)],
        ..cart()
    };

    let created = create(never_creating(MockTickets::new()), params).await;

    assert_eq!(
        created,
        Err("github:acme/blog#7 is outside the project `shop`: a ticket depends only on tickets of its own project".into())
    );
}

#[tokio::test]
async fn refuses_a_milestone_that_is_not_open_and_names_the_open_ones() {
    let params = CreateTicketParams {
        milestone: "1.1.0".into(),
        ..cart()
    };

    let created = create(never_creating(forge(DependencyStatus::Open)), params).await;

    assert_eq!(
        created,
        Err(
            "github:acme/shop has no open milestone `1.1.0`; its open milestones are: 1.2.0".into()
        )
    );
}

#[tokio::test]
async fn asks_for_a_milestone_to_be_created_when_the_repository_has_none_open() {
    let mut tickets = MockTickets::new();
    tickets
        .expect_milestones()
        .returning(|_| Box::pin(async { Ok(vec![milestone("1.1.0", false)]) }));

    let created = create(never_creating(tickets), cart()).await;

    assert_eq!(
        created,
        Err("github:acme/shop has no open milestone `1.2.0`; it has none: ask the user to create one".into())
    );
}

#[tokio::test]
async fn refuses_a_dependency_closed_without_a_merge() {
    let statuses = [DependencyStatus::Closed, DependencyStatus::NotPlanned];

    for status in statuses {
        let created = create(never_creating(forge(status)), cart()).await;

        assert_eq!(
            created,
            Err(
                "github:acme/shop#12 is closed without a merge, so it can never satisfy a dependency"
                    .into()
            ),
            "{status:?}"
        );
    }
}

#[tokio::test]
async fn refuses_a_dependency_that_does_not_exist() {
    let mut tickets = MockTickets::new();
    tickets
        .expect_milestones()
        .returning(|_| Box::pin(async { Ok(vec![milestone("1.2.0", true)]) }));
    tickets
        .expect_dependency()
        .returning(|_| Box::pin(async { Err(PortError::NotFound("issue".into())) }));

    let created = create(never_creating(tickets), cart()).await;

    assert_eq!(created, Err("github:acme/shop#12 does not exist".into()));
}

#[tokio::test]
async fn reports_a_forge_failure_to_the_agent() {
    let mut tickets = forge(DependencyStatus::Merged);
    tickets.expect_create().returning(|_| {
        Box::pin(async { Err(PortError::Denied("the app cannot write issues".into())) })
    });

    let created = create(tickets, cart()).await;

    assert_eq!(
        created,
        Err("the forge failed: denied: the app cannot write issues".into())
    );
}

/// Opens an MCP session with the server over an in-memory pipe, sends each request after the
/// handshake, and returns the `initialize` answer followed by one answer per request.
async fn session(server: TicketServer<MockTickets>, requests: &[Value]) -> Vec<Value> {
    let (client, transport) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move { server.serve(transport).await.unwrap().waiting().await });
    let (read, mut write) = tokio::io::split(client);
    let mut lines = BufReader::new(read).lines();
    let initialize = json!({
        "jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"},
        },
    });
    let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    for message in [initialize, initialized].iter().chain(requests) {
        write
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }
    let mut answers = Vec::new();
    while answers.len() <= requests.len() {
        let line = lines.next_line().await.unwrap().unwrap();
        answers.push(serde_json::from_str(&line).unwrap());
    }
    answers
}

#[tokio::test]
async fn introduces_itself_with_the_ticket_writing_skill() {
    let server = server(MockTickets::new());

    let answers = session(server, &[]).await;

    let result = &answers[0]["result"];
    assert_eq!(result["serverInfo"]["name"], "fournil");
    let instructions = result["instructions"].as_str().unwrap();
    assert!(
        instructions.starts_with("# Writing fournil tickets"),
        "{instructions}"
    );
    assert!(instructions.contains("Acceptance criteria"));
}

#[tokio::test]
async fn offers_its_tools_with_closed_input_schemas() {
    let server = server(MockTickets::new());
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});

    let answers = session(server, &[list]).await;

    let tools = answers[1]["result"]["tools"].as_array().unwrap();
    let mut names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(names, ["create_ticket", "list_milestones", "list_projects"]);
    let create = tools.iter().find(|t| t["name"] == "create_ticket").unwrap();
    assert_eq!(create["inputSchema"]["additionalProperties"], false);
}

#[tokio::test]
async fn answers_a_refused_call_with_a_tool_error_the_agent_reads() {
    let server = server(never_creating(MockTickets::new()));
    let call = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "create_ticket", "arguments": {
            "forge": "github", "path": "acme/shop", "title": "Add a cart",
            "description": "", "acceptance_criteria": [], "milestone": "1.2.0",
        }},
    });

    let answers = session(server, &[call]).await;

    let result = &answers[1]["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["content"][0]["text"],
        "the ticket has no acceptance criteria"
    );
}
