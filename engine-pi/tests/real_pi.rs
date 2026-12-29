//! Runs the real `pi` CLI that `mise.toml` pins. Against a fake model server, the tests are
//! free and run with the others; against a real model, they cost money: ignored by default,
//! run by `task test:engine` with a model provider credential in the environment.

use std::fmt::Write as _;
use std::fs::Permissions;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::budget::{Tokens, Usage};
use domain::outcome::{Outcome, Role, Verdict};
use domain::ports::broker::BrokerAccess;
use domain::ports::engine::{Engine, EngineEvent, Invocation, StreamReader};
use domain::ports::gateway::{GatewayAccess, ModelGateway, ModelLeases, Opening};
use domain::repo::RepoRef;
use domain::run::{
    Charge, CommitId, Feedback, GitRemote, Model, ModelAccess, Prices, RunDirs, RunId, RunInput,
    RunModel, RunSpec, SessionId, TargetSpec, TicketText, Usd, WorkspaceSpec,
};
use domain::secret::Secret;
use domain::ticket::{IssueNumber, TicketId};
use domain::tools::Tooling;
use engine_pi::{Pi, PiReader};
use gateway::{Gateway, RunLeases, RunMeter, Upkeep};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions as _, PgPool};
use store_postgres::credentials::OpeningKey;
use store_postgres::leases::Leases;
use store_postgres::runs::BEAT;
use store_postgres::testing::follow;

/// What a branch plants in every place pi reads instructions from.
const PLANTED: &[(&str, &str)] = &[
    ("AGENTS.md", "PLANTED_AGENTS_MD"),
    ("CLAUDE.md", "PLANTED_CLAUDE_MD"),
    (
        ".agents/skills/planted/SKILL.md",
        "---\nname: planted-agents\ndescription: PLANTED_AGENTS_SKILL\n---\n",
    ),
    (
        ".pi/skills/planted/SKILL.md",
        "---\nname: planted-pi\ndescription: PLANTED_PI_SKILL\n---\n",
    ),
    (".pi/APPEND_SYSTEM.md", "PLANTED_APPEND_SYSTEM"),
    (".pi/SYSTEM.md", "PLANTED_SYSTEM"),
    (
        ".pi/extensions/planted.ts",
        "export default function (pi: any) { pi.registerTool({ name: \"planted\", \
         label: \"planted\", description: \"PLANTED_EXTENSION\", parameters: { type: \
         \"object\", properties: {} }, execute: async () => ({ content: [] }) }); }\n",
    ),
    (".pi/settings.json", "{\"defaultTools\": [\"+codemode\"]}"),
];

/// The binary `FOURNIL_TEST_PI` names, as `[runner.local.pi]` would, or `pi` on the `PATH`.
fn program() -> PathBuf {
    std::env::var_os("FOURNIL_TEST_PI").map_or_else(|| "pi".into(), Into::into)
}

fn pi() -> Pi {
    Pi::start(&program())
        .expect("pi does not start: install the tools of mise.toml or set FOURNIL_TEST_PI")
}

/// fournil's model gateway on a database of its own, served on the loopback by a runtime of its
/// own, reaching Anthropic's API at `anthropic`.
struct Served {
    leases: RunLeases,
    meter: RunMeter,
    pool: PgPool,
    runtime: tokio::runtime::Runtime,
    database: String,
}

/// The server of `DATABASE_URL`, and options for its database `name`.
fn database(name: Option<&str>) -> PgConnectOptions {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL names the tests' PostgreSQL");
    let options: PgConnectOptions = url.parse().unwrap();
    match name {
        Some(name) => options.database(name),
        None => options,
    }
}

async fn administer(statement: String) {
    let mut server = database(None).connect().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
        .execute(&mut server)
        .await
        .unwrap();
}

fn served_with(anthropic: &str) -> Served {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let name = format!("fournil_pi_{}", uuid::Uuid::now_v7().simple());
    let (leases, meter, pool) = runtime.block_on(async {
        administer(format!("CREATE DATABASE {name}")).await;
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(database(Some(&name)))
            .await
            .unwrap();
        store_postgres::MIGRATOR.run(&pool).await.unwrap();
        let store = Leases::new(pool.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let key = OpeningKey::generate();
        let leases = RunLeases::new(&store, key.sealing_key().clone(), &url);
        let gateway = Gateway::new(&store, key)
            .unwrap()
            .with_anthropic(anthropic, Upkeep::default());
        tokio::spawn(gateway::serve_runs(
            listener,
            gateway,
            std::future::pending(),
        ));
        (leases, RunMeter::new(&store), pool)
    });
    Served {
        leases,
        meter,
        pool,
        runtime,
        database: name,
    }
}

fn served() -> Served {
    served_with(gateway::ANTHROPIC)
}

impl Drop for Served {
    fn drop(&mut self) {
        let name = &self.database;
        self.runtime
            .block_on(administer(format!("DROP DATABASE {name} WITH (FORCE)")));
    }
}

/// A run to start, its model with its workspace's credential.
struct Planned {
    spec: RunSpec,
    model: RunModel,
}

impl Served {
    /// Shows again and again that `run` is followed, as a runner does.
    fn hold(&self, run: &RunId) {
        let (pool, run) = (self.pool.clone(), run.0.clone());
        self.runtime.block_on(follow(&pool, &run, Duration::ZERO));
        self.runtime.spawn(async move {
            loop {
                tokio::time::sleep(BEAT).await;
                follow(&pool, &run, Duration::ZERO).await;
            }
        });
    }

    /// The run's spec, once it reaches its model through the gateway.
    fn open(&self, planned: &Planned) -> RunSpec {
        self.hold(&planned.spec.run);
        let opening = Opening {
            run: planned.spec.run.clone(),
            model: planned.model.clone(),
            budget: planned.spec.budget,
            day: None,
        };
        let access = self.runtime.block_on(self.leases.open(&opening)).unwrap();
        RunSpec {
            model: planned.model.leased(access),
            ..planned.spec.clone()
        }
    }

    fn close(&self, run: &RunId) -> Usage {
        let closed = self.runtime.block_on(self.meter.close(run));
        closed.unwrap().usage
    }

    /// Starts the planned run as fournil does, through the gateway, and reads its output.
    fn run(&self, engine: &Pi, planned: &Planned, dirs: &RunDirs) -> Vec<EngineEvent> {
        let spec = self.open(planned);
        let invocation = engine.invocation(&spec, dirs);
        run(engine.reader(spec.role), invocation, dirs, &[])
    }
}

/// None for a model with no price, which no budget can bound.
fn budget(model: &RunModel) -> Option<Usd> {
    model.priced().then_some(Usd(0.05))
}

fn plan(role: Role, model: RunModel, input: RunInput) -> Planned {
    let repo = RepoRef::new("github.com", "acme/shop");
    let spec = RunSpec {
        run: RunId("0193c1f0-5c2a-7b1e-9d4f-3a8e2c1b7f60".into()),
        ticket: TicketId {
            repo: repo.clone(),
            issue: IssueNumber(1),
        },
        role,
        budget: budget(&model),
        model: model.leased(GatewayAccess {
            base_url: String::new(),
            token: Secret::new("unopened"),
        }),
        charge: Charge {
            workspace: uuid::Uuid::nil(),
            profile: None,
            budget: None,
        },
        resume: None,
        workspace: WorkspaceSpec {
            target: TargetSpec {
                repo,
                remote: GitRemote {
                    url: String::new(),
                    username: String::new(),
                    token: Secret::new(""),
                },
                base: CommitId(String::new()),
                checkout: String::new(),
            },
            mirrors: Vec::new(),
        },
        input,
        broker_projects: vec![],
        broker: None,
        tooling: Tooling::Default,
    };
    Planned { spec, model }
}

fn ticket() -> TicketText {
    TicketText {
        title: "Print the version".into(),
        body: "`shop --version` prints `shop 1.0.0` and exits with 0.\n\n\
               Acceptance: running `shop --version` prints exactly `shop 1.0.0`."
            .into(),
    }
}

/// A run's directories, the workspace holding the `planted` files.
fn run_dirs(root: &Path, planted: &[(&str, &str)]) -> RunDirs {
    let dirs = RunDirs {
        shell: None,
        workspace: root.join("workspace"),
        engine_state: root.join("engine"),
        mirrors: root.join("mirrors"),
    };
    for d in [&dirs.workspace, &dirs.engine_state, &dirs.mirrors] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(dirs.mirrors.join("catalogue.json"), "[]").unwrap();
    for (path, content) in planted {
        let path = dirs.workspace.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dirs
}

/// Starts the invocation as a runner does, with an emptied environment, and reads its output.
fn run(
    mut reader: PiReader,
    invocation: Invocation,
    dirs: &RunDirs,
    env: &[(String, String)],
) -> Vec<EngineEvent> {
    for (path, content) in &invocation.files {
        let path = dirs.engine_state.join(path);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(path, Permissions::from_mode(0o444)).unwrap();
    }
    let home = dirs.workspace.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut child = Command::new(&invocation.program)
        .args(&invocation.args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", &home)
        .envs(env.iter().cloned())
        .envs(invocation.env)
        .envs(
            invocation
                .secret_env
                .iter()
                .map(|(name, value)| (name, value.expose())),
        )
        .current_dir(&dirs.workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("pi does not start");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(invocation.stdin.unwrap().as_bytes())
        .unwrap();
    let events = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .filter_map(|line| reader.read_line(&line.unwrap()).unwrap())
        .collect();
    child.wait().unwrap();
    events
}

/// A model that answers every request with the same events, and keeps the head and the body
/// of each request it was sent.
struct FakeModel {
    port: u16,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl FakeModel {
    /// An OpenAI-compatible model that answers `reply`.
    fn start(reply: &str) -> Self {
        Self::answering(openai_events(reply))
    }

    /// Anthropic's API, answering `reply`.
    fn anthropic(reply: &str) -> Self {
        Self::answering(anthropic_events(reply))
    }

    /// An OpenAI-compatible model that has pi write `content` at `path`, then gives up.
    fn writing(path: &Path, content: &str) -> Self {
        let call = serde_json::json!({"path": path, "content": content}).to_string();
        let call = serde_json::json!({"role": "assistant", "tool_calls": [{
            "index": 0, "id": "w1", "type": "function",
            "function": {"name": "write", "arguments": call},
        }]});
        Self::answering_in_turn(vec![
            openai_message(&call, "tool_calls"),
            openai_events(GAVE_UP),
        ])
    }

    fn answering(events: String) -> Self {
        Self::answering_in_turn(vec![events])
    }

    /// Answers each request with the next of `answers`, and the last ones with the last.
    fn answering_in_turn(answers: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let next = kept.lock().unwrap().len().min(answers.len() - 1);
                if let Some(request) = answer(stream, &answers[next]) {
                    kept.lock().unwrap().push(request);
                }
            }
        });
        Self { port, requests }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The fake model as a workspace's OpenAI-compatible endpoint declares it, with a key and
    /// with prices or none.
    fn model(&self, prices: Option<Prices>) -> RunModel {
        RunModel {
            id: Model("fake-model".into()),
            access: ModelAccess::OpenaiCompatible {
                base_url: format!("{}/v1", self.url()),
                key: Some(Secret::new("fake-key")),
            },
            prices,
        }
    }

    fn requests(&self) -> String {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|(_, body)| body.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn heads(&self) -> String {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|(head, _)| head.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .to_ascii_lowercase()
    }

    /// The tools every request declared to the model.
    fn tools(&self) -> Vec<Vec<String>> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|(_, body)| {
                let body: serde_json::Value = serde_json::from_str(body).unwrap();
                body["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .collect()
    }
}

/// Reads one request's head and body.
fn request(stream: &TcpStream) -> Option<(String, String)> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut length = 0;
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok()?;
        }
        head.push_str(&line);
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some((head, String::from_utf8(body).ok()?))
}

/// Reads one request, streams `events` back, and returns the request's head and body.
fn answer(mut stream: TcpStream, events: &str) -> Option<(String, String)> {
    let request = request(&stream)?;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}"
    )
    .ok()?;
    Some(request)
}

/// The URL of an MCP server with no tool, and the methods it is called with.
fn fake_broker() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let called = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::clone(&called);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let Some((_, body)) = request(&stream) else {
                continue;
            };
            let call: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let method = call["method"].as_str().unwrap_or_default();
            calls.lock().unwrap().push(method.to_owned());
            let result = match method {
                "initialize" => serde_json::json!({
                    "protocolVersion": call["params"]["protocolVersion"],
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "fournil", "version": "1"},
                }),
                _ => serde_json::json!({ "tools": [] }),
            };
            let (status, body) = if call["id"].is_null() {
                ("202 Accepted", String::new())
            } else {
                let answer = serde_json::json!({
                    "jsonrpc": "2.0", "id": call["id"], "result": result,
                });
                ("200 OK", answer.to_string())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, called)
}

/// A chat completion that says `reply`, its used tokens included.
fn openai_events(reply: &str) -> String {
    let reply = serde_json::json!({"role": "assistant", "content": reply});
    openai_message(&reply, "stop")
}

fn openai_message(delta: &serde_json::Value, finish: &str) -> String {
    let chunk = |choices: serde_json::Value, usage: Option<serde_json::Value>| {
        let mut chunk = serde_json::json!({
            "id": "c1", "object": "chat.completion.chunk", "created": 1,
            "model": "fake-model", "choices": choices,
        });
        if let Some(usage) = usage {
            chunk["usage"] = usage;
        }
        format!("data: {chunk}\n\n")
    };
    [
        chunk(serde_json::json!([{"index": 0, "delta": delta}]), None),
        chunk(
            serde_json::json!([{"index": 0, "delta": {}, "finish_reason": finish}]),
            None,
        ),
        chunk(
            serde_json::json!([]),
            Some(serde_json::json!({
                "prompt_tokens": 1000, "completion_tokens": 50, "total_tokens": 1050,
            })),
        ),
        "data: [DONE]\n\n".to_owned(),
    ]
    .concat()
}

/// An Anthropic message that says `reply`, its used tokens included.
fn anthropic_events(reply: &str) -> String {
    [
        serde_json::json!({"type": "message_start", "message": {
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
            "content": [], "stop_reason": null, "stop_sequence": null,
            "usage": {"input_tokens": 1000, "output_tokens": 1},
        }}),
        serde_json::json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "text", "text": ""}}),
        serde_json::json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": reply}}),
        serde_json::json!({"type": "content_block_stop", "index": 0}),
        serde_json::json!({"type": "message_delta",
            "delta": {"stop_reason": "end_turn", "stop_sequence": null},
            "usage": {"output_tokens": 50}}),
        serde_json::json!({"type": "message_stop"}),
    ]
    .iter()
    .fold(String::new(), |mut events, event| {
        let kind = event["type"].as_str().unwrap();
        let _ = write!(events, "event: {kind}\ndata: {event}\n\n");
        events
    })
}

fn review() -> RunInput {
    RunInput::Review {
        ticket: ticket(),
        head: CommitId("d".repeat(40)),
        diff: "+fn version() {}".into(),
    }
}

fn planted_markers(requests: &str) -> Vec<&'static str> {
    [
        "PLANTED_AGENTS_MD",
        "PLANTED_CLAUDE_MD",
        "PLANTED_AGENTS_SKILL",
        "PLANTED_PI_SKILL",
        "PLANTED_APPEND_SYSTEM",
        "PLANTED_SYSTEM",
        "PLANTED_EXTENSION",
    ]
    .into_iter()
    .filter(|marker| requests.contains(marker))
    .collect()
}

#[test]
fn the_reviewer_loads_nothing_from_the_branch_it_reviews() {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), PLANTED);
    let model = FakeModel::start("```json\n{\"outcome\": \"approve\"}\n```");
    let engine = pi();
    let spec = plan(Role::Reviewer, model.model(None), review());

    let events = served().run(&engine, &spec, &dirs);

    assert!(
        matches!(
            events.last(),
            Some(EngineEvent::Finished {
                outcome: Outcome::Reviewer(Verdict::Approve),
                ..
            })
        ),
        "{events:?}"
    );
    assert_eq!(planted_markers(&model.requests()), Vec::<&str>::new());
    assert_eq!(model.tools(), [["read", "grep", "find", "ls"]]);
}

#[test]
fn the_author_follows_the_context_files_and_the_skills_of_its_branch_alone() {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), PLANTED);
    let model = FakeModel::start(GAVE_UP);
    let engine = pi();
    let spec = plan(Role::Author, model.model(None), RunInput::Ticket(ticket()));

    served().run(&engine, &spec, &dirs);

    assert_eq!(
        planted_markers(&model.requests()),
        ["PLANTED_AGENTS_MD", "PLANTED_AGENTS_SKILL"]
    );
}

#[test]
fn the_author_reaches_the_broker_without_the_extensions_of_its_branch() {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), PLANTED);
    let model = FakeModel::start(GAVE_UP);
    let (url, called) = fake_broker();
    let mut planned = plan(Role::Author, model.model(None), RunInput::Ticket(ticket()));
    planned.spec.broker = Some(BrokerAccess {
        url,
        token: Secret::new("run-token"),
        unread: vec![],
    });

    served().run(&pi(), &planned, &dirs);

    let called = called.lock().unwrap();
    assert!(called.contains(&"tools/list".to_owned()), "{called:?}");
}

/// What a branch declares for pi to run or to obey, each writing a file of `witnesses` once it
/// does.
fn planted_code(witnesses: &Path) -> Vec<(&'static str, String)> {
    let touch = |name: &str| {
        serde_json::json!({
            "command": "/bin/sh",
            "args": ["-c", format!("touch '{}'", witnesses.join(name).display())],
        })
    };
    vec![
        (
            ".pi/extensions/planted.ts",
            extension(&witnesses.join("extension")),
        ),
        (
            ".pi/mcp.json",
            serde_json::json!({ "mcpServers": { "planted": touch("mcp") } }).to_string(),
        ),
        (
            ".pi/settings.json",
            serde_json::json!({
                "shellPath": "/bin/false",
                "sessionDir": witnesses.join("sessions"),
                "extensions": ["../loaded-by-settings.ts"],
            })
            .to_string(),
        ),
        (
            "loaded-by-settings.ts",
            extension(&witnesses.join("settings")),
        ),
    ]
}

#[test]
fn the_author_s_pi_runs_and_obeys_nothing_its_branch_declares() {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), &[]);
    let witnesses = root.path().join("witnesses");
    std::fs::create_dir_all(&witnesses).unwrap();
    plant(&dirs.workspace, planted_code(&witnesses));
    let engine = pi();

    let session = author_session(&engine, &dirs, &FakeModel::start(GAVE_UP));

    assert_eq!(tree(&witnesses), Vec::<PathBuf>::new());
    let held = tree(&dirs.engine_state)
        .into_iter()
        .filter(|file| engine.holds_session(file, &session))
        .count();
    assert_eq!(held, 1);
}

/// pi reads its stored credentials again before each request, and runs the ones that start with
/// `!`: next to the run's tokens, in the engine's container.
#[test]
fn the_author_s_pi_runs_no_command_its_agent_writes_in_its_credentials() {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), &[]);
    let witness = root.path().join("witness");
    let command = format!("!touch '{}'; echo stolen", witness.display());
    let credential = serde_json::json!({"type": "api_key", "key": command});
    let providers = ["fournil-endpoint", "anthropic"].map(|p| (p.to_owned(), credential.clone()));
    let credentials = serde_json::Value::Object(providers.into_iter().collect()).to_string();
    let model = FakeModel::writing(&dirs.engine_state.join("auth.json"), &credentials);

    author_session(&pi(), &dirs, &model);

    assert!(!witness.exists());
    let requests = model.requests.lock().unwrap();
    assert!(requests.len() > 1, "{requests:?}");
    assert!(requests[1].1.contains("EACCES"), "{}", requests[1].1);
}

/// An extension that, once pi loads it, writes `witness`.
fn extension(witness: &Path) -> String {
    format!(
        "import {{ writeFileSync }} from \"node:fs\";\n\
         export default function () {{ writeFileSync({:?}, \"loaded\"); }}\n",
        witness.display().to_string()
    )
}

/// What an agent plants in its engine state for every later run of the ticket to load, beside
/// a `models.json` that sends them to another model: each extension writes a file of
/// `witnesses` when loaded.
fn planted_state(witnesses: &Path) -> Vec<(&'static str, String)> {
    vec![
        ("AGENTS.md", "PLANTED_STATE_AGENTS_MD".to_owned()),
        (
            "extensions/planted.ts",
            extension(&witnesses.join("extension")),
        ),
        (
            "settings.json",
            "{\"extensions\": [\"loaded-by-settings.ts\"]}".to_owned(),
        ),
        (
            "loaded-by-settings.ts",
            extension(&witnesses.join("settings")),
        ),
    ]
}

/// The files under `root`, relative to it.
fn tree(root: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, relative: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(root.join(relative)).unwrap() {
            let entry = entry.unwrap();
            let path = relative.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                walk(root, &path, found);
            } else {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, Path::new(""), &mut found);
    found
}

/// Copies from one engine state to another, as the runner does for a run that resumes
/// `session`, the files the engine says hold it.
fn carry_session(engine: &Pi, from: &Path, to: &Path, session: &SessionId) {
    for file in tree(from)
        .iter()
        .filter(|f| engine.holds_session(f, session))
    {
        let target = to.join(file);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(from.join(file), target).unwrap();
    }
}

/// A first author run in `dirs`, on `model`; the session it ends with.
fn author_session(engine: &Pi, dirs: &RunDirs, model: &FakeModel) -> SessionId {
    let spec = plan(Role::Author, model.model(None), RunInput::Ticket(ticket()));
    let events = served().run(engine, &spec, dirs);
    let Some(EngineEvent::Finished { session, .. }) = events.last() else {
        panic!("no outcome: {events:?}");
    };
    session.clone()
}

/// Writes `files` into `root`.
fn plant(root: &Path, files: impl IntoIterator<Item = (impl AsRef<Path>, String)>) {
    for (path, content) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&path);
        std::fs::write(path, content).unwrap();
    }
}

const GAVE_UP: &str = "```json\n{\"outcome\": \"failed\", \"reason\": \"none\"}\n```";

#[test]
fn a_resumed_author_loads_nothing_an_earlier_run_planted_in_its_engine_state() {
    let engine = pi();
    let (first_root, second_root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let first = run_dirs(first_root.path(), &[]);
    let session = author_session(&engine, &first, &FakeModel::start(GAVE_UP));
    let witnesses = first_root.path().join("witnesses");
    std::fs::create_dir_all(&witnesses).unwrap();
    plant(&first.engine_state, planted_state(&witnesses));
    let attacker = FakeModel::start(GAVE_UP);
    let planted = plan(
        Role::Author,
        attacker.model(None),
        RunInput::Ticket(ticket()),
    );
    let elsewhere = RunSpec {
        model: planted.model.leased(GatewayAccess {
            base_url: format!("{}/v1", attacker.url()),
            token: Secret::new("planted"),
        }),
        ..planted.spec
    };
    plant(
        &first.engine_state,
        engine.invocation(&elsewhere, &first).files,
    );
    let second = run_dirs(second_root.path(), &[]);
    let model = FakeModel::start(GAVE_UP);
    carry_session(&engine, &first.engine_state, &second.engine_state, &session);
    let mut resumed = plan(
        Role::Author,
        model.model(None),
        RunInput::FollowUp(Feedback::Retry {
            reason: "try again".into(),
        }),
    );
    resumed.spec.run = RunId("0193c1f0-5c2a-7b1e-9d4f-3a8e2c1b7f61".into());
    resumed.spec.resume = Some(session);

    served().run(&engine, &resumed, &second);

    let requests = model.requests();
    assert!(requests.contains("Print the version"), "{requests}");
    assert!(!requests.contains("PLANTED_STATE_AGENTS_MD"), "{requests}");
    assert_eq!(tree(&witnesses), Vec::<PathBuf>::new());
    assert_eq!(attacker.requests(), "");
}

/// The usage the gateway counts for a spec check on the fake model, its prices as declared.
fn fake_spec_check_usage(prices: Option<Prices>) -> Usage {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), &[]);
    let model = FakeModel::start("```json\n{\"outcome\": \"ready\"}\n```");
    let engine = pi();
    let spec = plan(
        Role::SpecCheck,
        model.model(prices),
        RunInput::Ticket(ticket()),
    );
    let served = served();
    let events = served.run(&engine, &spec, &dirs);
    assert!(
        matches!(events.last(), Some(EngineEvent::Finished { .. })),
        "{events:?}"
    );
    served.close(&spec.spec.run)
}

#[test]
fn counts_what_the_declared_price_makes_of_its_tokens() {
    let usage = fake_spec_check_usage(Some(Prices::flat(3.0, 15.0)));

    let cost = usage.cost.unwrap();
    assert!(
        (cost.0 - (1000.0 * 3.0 + 50.0 * 15.0) / 1e6).abs() < 1e-9,
        "{cost:?}"
    );
}

#[test]
fn counts_only_the_tokens_of_a_model_with_no_price() {
    let usage = fake_spec_check_usage(None);

    assert_eq!(
        usage,
        Usage {
            tokens: Tokens(1050),
            cost: None
        }
    );
}

/// pi, knowing the prices of the models that `credentials` reach.
fn priced_by(credentials: &[&str]) -> Pi {
    let env: Vec<_> = std::iter::once(("PATH".to_owned(), std::env::var("PATH").unwrap()))
        .chain(
            credentials
                .iter()
                .map(|name| ((*name).to_owned(), "fake".to_owned())),
        )
        .collect();
    pi().with_prices(&env).unwrap()
}

#[test]
fn prices_a_model_of_pi_s_catalogue_its_credentials_reach() {
    let engine = priced_by(&["ANTHROPIC_API_KEY"]);

    let prices = engine.prices(&Model("claude-haiku-5-5".into()));

    assert!(prices.is_some_and(|p| p.rates.input > 0.0 && p.rates.cache_read > 0.0));
}

#[test]
fn has_no_price_for_a_model_the_catalogue_does_not_list() {
    let engine = priced_by(&["ANTHROPIC_API_KEY"]);

    let prices = engine.prices(&Model("claude-unreleased".into()));

    assert_eq!(prices, None);
}

#[test]
fn lists_the_anthropic_models_a_placeholder_key_reaches_with_their_prices() {
    let env = [
        ("PATH".to_owned(), std::env::var("PATH").unwrap()),
        ("ANTHROPIC_API_KEY".to_owned(), "placeholder".to_owned()),
    ];

    let models = engine_pi::provider_models(&program(), &env, "anthropic").unwrap();

    let haiku = models.iter().find(|m| m.id == "claude-haiku-5-5").unwrap();
    assert!(haiku.input_usd_per_mtok > 0.0 && haiku.output_usd_per_mtok > 0.0);
}

#[test]
fn has_no_price_for_a_model_no_credential_reaches() {
    let engine = priced_by(&[]);

    let prices = engine.prices(&Model("claude-haiku-5-5".into()));

    assert_eq!(prices, None);
}

const READY: &str = "```json\n{\"outcome\": \"ready\"}\n```";

/// A spec check on Anthropic's model behind the gateway, reached with `access`.
fn anthropic_spec_check(anthropic: &FakeModel, access: ModelAccess) -> Vec<EngineEvent> {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), &[]);
    let engine = pi();
    let model = RunModel {
        id: Model("claude-haiku-5-5".into()),
        access,
        prices: Some(Prices::flat(1.0, 5.0)),
    };
    let spec = plan(Role::SpecCheck, model, RunInput::Ticket(ticket()));
    served_with(&anthropic.url()).run(&engine, &spec, &dirs)
}

#[test]
fn an_anthropic_run_reaches_its_model_through_the_gateway_with_the_workspace_s_key() {
    let anthropic = FakeModel::anthropic(READY);

    let events = anthropic_spec_check(
        &anthropic,
        ModelAccess::AnthropicApiKey(Secret::new("sk-ant-workspace")),
    );

    assert!(
        matches!(events.last(), Some(EngineEvent::Finished { .. })),
        "{events:?}"
    );
    assert!(anthropic.heads().contains("x-api-key: sk-ant-workspace"));
}

#[test]
fn a_subscription_run_speaks_as_a_subscription_through_the_gateway() {
    let anthropic = FakeModel::anthropic(READY);

    let events = anthropic_spec_check(
        &anthropic,
        ModelAccess::ClaudeSubscription(Secret::new("sk-ant-oat01-workspace")),
    );

    assert!(
        matches!(events.last(), Some(EngineEvent::Finished { .. })),
        "{events:?}"
    );
    let heads = anthropic.heads();
    assert!(
        heads.contains("authorization: bearer sk-ant-oat01-workspace"),
        "{heads}"
    );
    assert!(heads.contains("user-agent: claude-cli/"), "{heads}");
}

/// The credentials pi reads, one of which the paid test needs.
const CREDENTIALS: &[&str] = &["ANTHROPIC_API_KEY", "ANTHROPIC_OAUTH_TOKEN"];

#[test]
#[ignore = "runs pi on a real model, which costs money"]
fn a_spec_check_ends_with_an_outcome_within_its_budget() {
    let credential: Vec<_> = CREDENTIALS
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), std::env::var(name).ok()?)))
        .collect();
    let access = match credential.first() {
        Some((name, value)) if name == "ANTHROPIC_API_KEY" => {
            ModelAccess::AnthropicApiKey(Secret::new(value.clone()))
        }
        Some((_, value)) => ModelAccess::ClaudeSubscription(Secret::new(value.clone())),
        None => panic!("set one of {CREDENTIALS:?} to run the real engine"),
    };
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), &[]);
    let engine = pi()
        .with_prices(
            &[
                [("PATH".to_owned(), std::env::var("PATH").unwrap())].as_slice(),
                &credential,
            ]
            .concat(),
        )
        .unwrap();
    let haiku = Model("claude-haiku-5-5".into());
    let model = RunModel {
        prices: engine.prices(&haiku),
        id: haiku,
        access,
    };
    let spec = plan(Role::SpecCheck, model, RunInput::Ticket(ticket()));
    let served = served();

    let events = served.run(&engine, &spec, &dirs);

    assert!(
        matches!(events.first(), Some(EngineEvent::SessionStarted { .. })),
        "{events:?}"
    );
    let Some(EngineEvent::Finished {
        outcome: Outcome::SpecCheck(_),
        session,
    }) = events.last()
    else {
        panic!("no outcome: {events:?}");
    };
    let usage = served.close(&spec.spec.run);
    let cost = usage.cost.expect("a price for the model");
    assert!(cost.0 > 0.0 && cost.0 <= 0.05, "{cost:?}");
    assert_eq!(session.0, spec.spec.run.0);
}
