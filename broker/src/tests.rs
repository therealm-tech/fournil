use domain::config::Component;
use domain::event::Cause;
use domain::outcome::Role;
use domain::ports::PortError;
use domain::ports::broker::{BrokerAccess, BrokerAccesses as _};
use domain::ports::runner::Runs as _;
use domain::repo::RepoRef;
use domain::secret::Secret;
use domain::ticket::{IssueNumber, TicketId};
use reqwest::StatusCode;
use rmcp::ServiceExt as _;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};
use sqlx::PgPool;
use store_postgres::Database;
use store_postgres::credentials::OpeningKey;
use store_postgres::testing::{announcement, as_component, run_spec, unreachable};
use tokio::net::TcpStream;
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use super::*;

fn grant(issue: u64, run: &str) -> Grant {
    Grant {
        workspace: Uuid::from_u128(1),
        projects: vec!["shop".into()],
        ticket: TicketId {
            repo: RepoRef::new("github.com", "acme/shop"),
            issue: IssueNumber(issue),
        },
        run: RunId(run.into()),
        role: Role::Author,
    }
}

async fn accesses(pool: &PgPool) -> RunAccesses {
    let scheduler = as_component(pool, Component::Scheduler).await;
    RunAccesses::new(Broker::new(scheduler), "http://broker.test/mcp")
}

/// Asks for a run as the scheduler does, its access opened first.
async fn admit(pool: &PgPool, issue: u64, run: &str) -> BrokerAccess {
    let access = accesses(pool).await.open(&grant(issue, run)).await.unwrap();
    let spec = run_spec(run, issue);
    let key = OpeningKey::generate();
    Database::from_pool(pool.clone())
        .runs()
        .sealed_to(key.sealing_key().clone())
        .start(&spec, &announcement(&spec), &Cause::start())
        .await
        .unwrap();
    access
}

async fn end(pool: &PgPool, run: &str) {
    sqlx::query(
        "UPDATE runs SET ended_at = now(), encapsulated_key = NULL, ciphertext = NULL \
         WHERE run_id = $1",
    )
    .bind(run)
    .execute(pool)
    .await
    .unwrap();
}

/// A replica of the broker serving on the loopback, as its own role, until the test ends.
struct Replica {
    broker: MessageBroker,
    port: u16,
    stop: CancellationToken,
    _stopped: DropGuard,
}

impl Replica {
    async fn on(pool: &PgPool) -> Self {
        Self::connected(as_component(pool, Component::Broker).await).await
    }

    async fn connected(pool: PgPool) -> Self {
        let (listener, _) = bind_loopback().await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let broker =
            MessageBroker::new(&Broker::new(pool), format!("http://broker.test:{port}/mcp"));
        let stop = CancellationToken::new();
        tokio::spawn(serve_runs(listener, broker.clone(), stop.clone()));
        Self {
            broker,
            port,
            stop: stop.clone(),
            _stopped: stop.drop_guard(),
        }
    }

    /// Waits for the replica to have taken its stop: it listens no more.
    async fn refusing_connections(&self) {
        while TcpStream::connect(("127.0.0.1", self.port)).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Sends one JSON-RPC request naming the replica `host`.
    async fn send_as(
        &self,
        host: &str,
        token: Option<&Secret>,
        request: Value,
    ) -> reqwest::Response {
        let mut post = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{}/mcp", self.port))
            .header("Host", host)
            .header("Accept", "application/json, text/event-stream")
            .json(&request);
        if let Some(token) = token {
            post = post.bearer_auth(token.expose());
        }
        post.send().await.unwrap()
    }

    async fn send(&self, token: Option<&Secret>, request: Value) -> reqwest::Response {
        self.send_as("127.0.0.1", token, request).await
    }

    async fn client(&self, token: &Secret) -> Client {
        let url = format!("http://127.0.0.1:{}/mcp", self.port);
        let config = StreamableHttpClientTransportConfig::with_uri(url)
            .auth_header(token.expose().to_owned());
        ().serve(StreamableHttpClientTransport::from_config(config))
            .await
            .unwrap()
    }
}

type Client = rmcp::service::RunningService<rmcp::RoleClient, ()>;

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        },
    })
}

fn tool_call(tool: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments},
    })
}

async fn call(client: &Client, tool: &'static str, arguments: Value) -> Value {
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

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn hands_through_one_replica_a_message_posted_through_another(pool: PgPool) {
    let (one, other) = (Replica::on(&pool).await, Replica::on(&pool).await);
    let author = admit(&pool, 2, "r2").await;
    let reader = admit(&pool, 1, "r1").await;
    let author = one.client(&author.token).await;
    let reader = other.client(&reader.token).await;
    let message = json!({"message": "currency is required"});
    call(&author, "broadcast", message).await;

    let inbox = call(&reader, "read_messages", json!({})).await;

    assert_eq!(inbox["notice"], server::NOTICE);
    assert_eq!(inbox["messages"][0]["from"], "github.com:acme/shop#2");
    assert_eq!(inbox["messages"][0]["text"], "currency is required");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_a_run_whose_requests_reach_one_replica_then_another(pool: PgPool) {
    let (one, other) = (Replica::on(&pool).await, Replica::on(&pool).await);
    let access = admit(&pool, 1, "r1").await;
    let opened = one.send(Some(&access.token), initialize()).await;
    assert_eq!(opened.status(), StatusCode::OK);
    assert!(!opened.headers().contains_key("Mcp-Session-Id"));

    let request = tool_call("broadcast", &json!({"message": "currency is required"}));
    let answered = other.send(Some(&access.token), request).await;

    assert_eq!(answered.status(), StatusCode::OK);
    let answer: Value = answered.json().await.unwrap();
    assert!(
        answer["result"]["structuredContent"]["id"].is_string(),
        "{answer}"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn does_not_start_when_the_runs_have_no_broker_to_reach(pool: PgPool) {
    let args = Args {
        listen: ([127, 0, 0, 1], 0).into(),
    };
    let database = Database::from_pool(pool);

    let served = serve(&args, None, &database, CancellationToken::new()).await;

    assert!(matches!(served, Err(CommandError::NoEndpoint)));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_request_without_a_token(pool: PgPool) {
    let replica = Replica::on(&pool).await;

    let answered = replica.send(None, initialize()).await;

    assert_eq!(answered.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_token_it_never_gave(pool: PgPool) {
    let replica = Replica::on(&pool).await;
    admit(&pool, 1, "r1").await;

    let token = Secret::new("0".repeat(64));
    let answered = replica.send(Some(&token), initialize()).await;

    assert_eq!(answered.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_the_token_of_a_run_that_ended(pool: PgPool) {
    let replica = Replica::on(&pool).await;
    let access = admit(&pool, 1, "r1").await;
    end(&pool, "r1").await;

    let answered = replica.send(Some(&access.token), initialize()).await;

    assert_eq!(answered.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn answers_that_it_is_unavailable_when_it_cannot_check_a_token() {
    let replica = Replica::connected(unreachable()).await;

    let token = Secret::new("0".repeat(64));
    let answered = replica.send(Some(&token), initialize()).await;

    assert_eq!(answered.status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// Waits for an append to be held back by the log's lock.
async fn append_waiting(pool: &PgPool) {
    let waiting = "SELECT EXISTS (SELECT FROM pg_locks l JOIN pg_database d ON d.oid = l.database \
         WHERE d.datname = current_database() AND l.locktype = 'advisory' AND NOT l.granted)";
    while !sqlx::query_scalar::<_, bool>(waiting)
        .fetch_one(pool)
        .await
        .unwrap()
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn finishes_the_call_under_way_when_it_stops(pool: PgPool) {
    let replica = Replica::on(&pool).await;
    let access = admit(&pool, 1, "r1").await;
    let fact = tool_call("broadcast", &json!({"message": "currency is required"}));
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(7381247448471859047)")
        .execute(&mut *writer)
        .await
        .unwrap();
    let stopping = async {
        append_waiting(&pool).await;
        replica.stop.cancel();
        replica.refusing_connections().await;
        writer.rollback().await.unwrap();
    };

    let (answered, ()) = tokio::join!(replica.send(Some(&access.token), fact), stopping);

    assert_eq!(answered.status(), StatusCode::OK);
    assert!(
        answered
            .text()
            .await
            .unwrap()
            .contains(r#""isError":false"#)
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_a_run_naming_it_by_its_url(pool: PgPool) {
    let replica = Replica::on(&pool).await;
    let access = admit(&pool, 1, "r1").await;

    let host = format!("broker.test:{}", replica.port);
    let answered = replica.send_as(&host, Some(&access.token), initialize());

    assert_eq!(answered.await.status(), StatusCode::OK);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_request_naming_another_host(pool: PgPool) {
    let replica = Replica::on(&pool).await;
    let access = admit(&pool, 1, "r1").await;

    let host = format!("rebound.test:{}", replica.port);
    let answered = replica.send_as(&host, Some(&access.token), initialize());

    assert_eq!(answered.await.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_an_empty_message(pool: PgPool) {
    let replica = Replica::on(&pool).await;

    let refused = replica.broker.post(&grant(1, "r1"), "  \n").await;

    assert!(matches!(refused, Err(Refusal::Empty)), "{refused:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_message_over_the_size_limit(pool: PgPool) {
    let replica = Replica::on(&pool).await;
    let text = "é".repeat(MAX_MESSAGE_BYTES / 2 + 1);

    let refused = replica.broker.post(&grant(1, "r1"), &text).await;

    assert!(
        matches!(refused, Err(Refusal::TooLong(2050))),
        "{refused:?}"
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn refuses_a_message_past_the_most_a_run_may_post(pool: PgPool) {
    let replica = Replica::on(&pool).await;
    admit(&pool, 1, "r1").await;
    for n in 0..MAX_MESSAGES_PER_RUN {
        let (author, fact) = (grant(1, "r1"), format!("fact {n}"));
        replica.broker.post(&author, &fact).await.unwrap();
    }

    let refused = replica.broker.post(&grant(1, "r1"), "one more").await;

    assert!(matches!(refused, Err(Refusal::TooMany)), "{refused:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_no_more_calls_of_a_run_at_once_than_it_may_have(pool: PgPool) {
    let replica = Replica::on(&pool).await;
    let run = RunId("r1".into());
    let slots: Vec<_> = (0..MAX_CALLS).map(|_| replica.broker.slot(&run)).collect();

    let refused = replica.broker.post(&grant(1, "r1"), "one more").await;

    assert!(slots.iter().all(Option::is_some));
    assert!(matches!(refused, Err(Refusal::Busy)), "{refused:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn opens_no_access_but_an_author_s(pool: PgPool) {
    let accesses = accesses(&pool).await;

    for role in [Role::Reviewer, Role::SpecCheck] {
        let grant = Grant {
            role,
            ..grant(1, "r1")
        };

        let opened = accesses.open(&grant).await;

        assert!(matches!(opened, Err(PortError::Denied(_))), "{opened:?}");
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_each_run_a_token_of_256_bits(pool: PgPool) {
    let accesses = accesses(&pool).await;

    let one = accesses.open(&grant(1, "r1")).await.unwrap().token;
    let other = accesses.open(&grant(2, "r2")).await.unwrap().token;

    assert_eq!(one.expose().len(), 64);
    assert!(one != other, "two runs have one token");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_no_token_in_the_database(pool: PgPool) {
    let access = admit(&pool, 1, "r1").await;

    let kept: String = sqlx::query_scalar("SELECT a::text FROM broker_access AS a")
        .fetch_one(&pool)
        .await
        .unwrap();

    assert!(!kept.contains(access.token.expose()), "the token is stored");
}

#[tokio::test]
async fn gives_the_url_the_runs_reach_the_bound_address_at() {
    let address = "127.0.0.1:0".parse().unwrap();

    let (_, url) = crate::bind(address, "http://fournil-broker.fournil.svc:7070/")
        .await
        .unwrap();

    assert_eq!(url, "http://fournil-broker.fournil.svc:7070/mcp");
}
