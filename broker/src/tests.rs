use std::sync::{Arc, Mutex};

use domain::event::{Event, EventKind, Payload, TicketMoved};
use domain::lifecycle::{Next, Trigger};
use domain::outcome::Role;
use domain::ports::event_log::Position;
use domain::repo::RepoRef;
use domain::ticket::{IssueNumber, TicketId, TicketState};
use rmcp::ServiceExt as _;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;

type Recorded = Arc<Mutex<Vec<Event>>>;

mockall::mock! {
    Log {}

    impl EventLog for Log {
        fn append(&self, event: &NewEvent) -> impl Future<Output = PortResult<EventId>> + Send;
    }

    impl EventHistory for Log {
        fn since(
            &self,
            after: Position,
            types: &'static [&'static str],
        ) -> impl Future<Output = PortResult<(Vec<Event>, Position)>> + Send;
    }
}

fn recording_log() -> (MockLog, Recorded) {
    let recorded = Recorded::default();
    let kept = Arc::clone(&recorded);
    let read = Arc::clone(&recorded);
    let mut log = MockLog::new();
    log.expect_append().returning(move |event| {
        let id = EventId::generate();
        kept.lock().unwrap().push(event.stored(id));
        Box::pin(std::future::ready(Ok(id)))
    });
    log.expect_since().returning(move |after, _| {
        let events = read.lock().unwrap();
        let from = usize::try_from(after.0).unwrap();
        let end = Position(events.len().try_into().unwrap());
        Box::pin(std::future::ready(Ok((events[from..].to_vec(), end))))
    });
    (log, recorded)
}

fn kinds(recorded: &Recorded) -> Vec<EventKind> {
    recorded
        .lock()
        .unwrap()
        .iter()
        .map(|e| match &e.payload {
            Payload::Known(kind) => kind.clone(),
            unknown @ Payload::Unknown { .. } => panic!("{unknown:?}"),
        })
        .collect()
}

fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github.com", "acme/shop"),
        issue: IssueNumber(issue),
    }
}

fn acme() -> Uuid {
    Uuid::from_u128(0xac)
}

fn grant(issue: u64, run: &str) -> Grant {
    Grant {
        workspace: acme(),
        projects: vec!["shop".into()],
        ticket: ticket(issue),
        run: RunId(run.into()),
        role: Role::Author,
    }
}

fn broker() -> (MessageBroker<MockLog>, Recorded) {
    let (log, recorded) = recording_log();
    (MessageBroker::new(log, "http://127.0.0.1:1/mcp"), recorded)
}

#[tokio::test]
async fn records_a_message_under_the_grant_of_the_run_that_posted_it() {
    let (broker, recorded) = broker();

    broker
        .post(&grant(1, "r1"), "  POST /orders requires currency  ")
        .await
        .unwrap();

    assert_eq!(
        kinds(&recorded),
        [EventKind::from(MessagePosted {
            ticket: (&ticket(1)).into(),
            workspace_id: Some(acme()),
            projects: vec!["shop".into()],
            run_id: "r1".into(),
            role: "author".into(),
            text: "POST /orders requires currency".into(),
        })]
    );
}

#[tokio::test]
async fn refuses_an_empty_message() {
    let (broker, _) = broker();

    let posted = broker.post(&grant(1, "r1"), " \n ").await;

    assert!(matches!(posted, Err(Refusal::Empty)), "{posted:?}");
}

#[tokio::test]
async fn refuses_a_message_over_the_size_limit() {
    let (broker, _) = broker();

    let posted = broker
        .post(&grant(1, "r1"), &"x".repeat(MAX_MESSAGE_BYTES + 1))
        .await;

    assert!(matches!(posted, Err(Refusal::TooLong(_))), "{posted:?}");
}

#[tokio::test]
async fn refuses_a_message_past_the_most_a_run_may_post() {
    let (broker, _) = broker();
    for n in 0..MAX_MESSAGES_PER_RUN {
        broker.post(&grant(1, "r1"), &n.to_string()).await.unwrap();
    }

    let posted = broker.post(&grant(1, "r1"), "one more").await;

    assert!(matches!(posted, Err(Refusal::TooMany)), "{posted:?}");
}

#[tokio::test]
async fn hands_a_run_its_ticket_s_unread_messages_when_it_opens_and_records_the_reading() {
    let (broker, recorded) = broker();
    broker
        .post(&grant(2, "r2"), "currency is required")
        .await
        .unwrap();

    let access = broker.open(grant(1, "r1")).await.unwrap();

    assert_eq!(texts(&access.unread), ["currency is required"]);
    let EventKind::MessageRead(read) = kinds(&recorded).pop().unwrap() else {
        panic!("{:?}", kinds(&recorded));
    };
    assert_eq!(read.run_id, "r1");
    assert_eq!(read.message_ids, [access.unread[0].id]);
}

fn texts(messages: &[BrokerMessage]) -> Vec<&str> {
    messages.iter().map(|m| m.text.as_str()).collect()
}

#[tokio::test]
async fn never_hands_a_run_what_a_run_of_another_workspace_posted_in_the_same_project() {
    let (broker, _) = broker();
    let elsewhere = Grant {
        workspace: Uuid::from_u128(0xbe),
        ticket: TicketId {
            repo: RepoRef::new("github.com", "beta/shop"),
            issue: IssueNumber(2),
        },
        ..grant(2, "r2")
    };
    broker
        .post(&elsewhere, "currency is required")
        .await
        .unwrap();

    let access = broker.open(grant(1, "r1")).await.unwrap();

    assert!(access.unread.is_empty(), "{:?}", access.unread);
}

#[tokio::test]
async fn records_no_reading_when_there_is_nothing_to_read() {
    let (broker, recorded) = broker();

    broker.open(grant(1, "r1")).await.unwrap();

    assert_eq!(kinds(&recorded), Vec::<EventKind>::new());
}

#[tokio::test]
async fn hands_a_message_over_only_once() {
    let (broker, _) = broker();
    broker
        .post(&grant(2, "r2"), "currency is required")
        .await
        .unwrap();
    broker.open(grant(1, "r1")).await.unwrap();

    let again = broker.deliver(&grant(1, "r1")).await.unwrap();

    assert!(again.is_empty(), "{again:?}");
}

#[tokio::test]
async fn forgets_the_messages_of_a_ticket_another_component_let_go() {
    let (broker, recorded) = broker();
    broker
        .post(&grant(2, "r2"), "currency is required")
        .await
        .unwrap();
    let merged = TicketMoved::new(
        &ticket(2),
        None,
        0,
        TicketState::Merging,
        Trigger::IssueClosed,
        Next::Untracked,
    );
    let merged = NewEvent::new(
        Source::Scheduler,
        jiff::Timestamp::now() + jiff::SignedDuration::from_secs(1),
        &Cause::start(),
        merged,
    );
    recorded
        .lock()
        .unwrap()
        .push(merged.stored(EventId::generate()));

    let unread = broker.deliver(&grant(1, "r1")).await.unwrap();

    assert!(unread.is_empty(), "{unread:?}");
}

#[tokio::test]
async fn never_admits_a_reviewer() {
    let (broker, _) = broker();
    let reviewer = Grant {
        role: Role::Reviewer,
        ..grant(1, "r1")
    };

    let access = broker.open(reviewer).await;

    assert!(matches!(access, Err(PortError::Denied(_))), "{access:?}");
}

#[tokio::test]
async fn admits_the_token_it_gave_and_no_other() {
    let (broker, _) = broker();
    let access = broker.open(grant(1, "r1")).await.unwrap();

    let admitted = [
        broker.admitted(access.token.expose()),
        broker.admitted("0".repeat(64).as_str()),
    ];

    assert_eq!(admitted, [Some(grant(1, "r1")), None]);
}

#[tokio::test]
async fn gives_each_run_a_token_of_256_bits() {
    let (broker, _) = broker();

    let tokens = [
        broker.open(grant(1, "r1")).await.unwrap().token,
        broker.open(grant(2, "r2")).await.unwrap().token,
    ];

    assert_eq!(tokens[0].expose().len(), 64);
    assert_ne!(tokens[0], tokens[1]);
}

#[tokio::test]
async fn refuses_the_token_of_a_closed_run() {
    let (broker, _) = broker();
    let access = broker.open(grant(1, "r1")).await.unwrap();
    broker.close(&RunId("r1".into()));

    let admitted = broker.admitted(access.token.expose());

    assert_eq!(admitted, None);
}

#[tokio::test]
async fn gives_the_url_the_runs_reach_the_bound_address_at() {
    let address = "127.0.0.1:0".parse().unwrap();

    let (_, url) = crate::bind(address, "http://fournil-broker.fournil.svc:7070/")
        .await
        .unwrap();

    assert_eq!(url, "http://fournil-broker.fournil.svc:7070/mcp");
}

/// Serves a broker the runs reach at `http://broker.test:<port>/mcp`, on the loopback; returns
/// it and the port.
async fn served_as_a_service() -> (MessageBroker<MockLog>, u16, CancellationGuard) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let (log, _) = recording_log();
    let broker = MessageBroker::new(log, format!("http://broker.test:{port}/mcp"));
    let stop = tokio_util::sync::CancellationToken::new();
    tokio::spawn(serve(listener, broker.clone(), stop.clone()));
    (broker, port, stop.drop_guard())
}

/// The status of an MCP `initialize` sent to the loopback's `port` with `host` as `Host`.
async fn initialize_as(port: u16, host: &str, token: &Secret) -> reqwest::StatusCode {
    reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/mcp"))
        .header("Host", host)
        .header("Accept", "application/json, text/event-stream")
        .bearer_auth(token.expose())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"},
            },
        }))
        .send()
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn answers_a_run_naming_it_by_its_url() {
    let (broker, port, _stop) = served_as_a_service().await;
    let access = broker.open(grant(1, "r1")).await.unwrap();

    let status = initialize_as(port, &format!("broker.test:{port}"), &access.token).await;

    assert_eq!(status, reqwest::StatusCode::OK);
}

#[tokio::test]
async fn refuses_a_request_naming_another_host() {
    let (broker, port, _stop) = served_as_a_service().await;
    let access = broker.open(grant(1, "r1")).await.unwrap();

    let status = initialize_as(port, &format!("rebound.test:{port}"), &access.token).await;

    assert_eq!(status, reqwest::StatusCode::FORBIDDEN);
}

/// A broker serving on the loopback, until the test ends.
async fn served() -> (MessageBroker<MockLog>, CancellationGuard) {
    let (listener, url) = bind_loopback().await.unwrap();
    let (log, _) = recording_log();
    let broker = MessageBroker::new(log, url);
    let stop = tokio_util::sync::CancellationToken::new();
    tokio::spawn(serve(listener, broker.clone(), stop.clone()));
    (broker, stop.drop_guard())
}

type CancellationGuard = tokio_util::sync::DropGuard;

/// A client of the broker at `url`, or `None` when it refuses the session.
async fn client(
    url: &str,
    token: Option<&Secret>,
) -> Option<rmcp::service::RunningService<rmcp::RoleClient, ()>> {
    let mut config = StreamableHttpClientTransportConfig::with_uri(url.to_owned());
    if let Some(token) = token {
        config = config.auth_header(token.expose().to_owned());
    }
    ().serve(StreamableHttpClientTransport::from_config(config))
        .await
        .ok()
}

async fn call(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tool: &'static str,
    arguments: Value,
) -> Value {
    let Value::Object(arguments) = arguments else {
        panic!("arguments must be an object");
    };
    let result = client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments))
        .await
        .unwrap();
    assert_ne!(result.is_error, Some(true), "{result:?}");
    result.structured_content.unwrap()
}

#[tokio::test]
async fn refuses_a_client_without_a_token() {
    let (broker, _stop) = served().await;

    let client = client(&broker.inner.url, None).await;

    assert!(client.is_none());
}

#[tokio::test]
async fn carries_a_broadcast_to_another_run_of_the_project_framed_as_untrusted() {
    let (broker, _stop) = served().await;
    let author = broker.open(grant(2, "r2")).await.unwrap();
    let reader = broker.open(grant(1, "r1")).await.unwrap();
    let author = client(&author.url, Some(&author.token)).await.unwrap();
    let reader = client(&reader.url, Some(&reader.token)).await.unwrap();
    call(
        &author,
        "broadcast",
        json!({"message": "currency is required"}),
    )
    .await;

    let inbox = call(&reader, "read_messages", json!({})).await;

    assert_eq!(inbox["notice"], server::NOTICE);
    assert_eq!(inbox["messages"][0]["from"], "github.com:acme/shop#2");
    assert_eq!(inbox["messages"][0]["text"], "currency is required");
}
