//! Runs the real `pi` CLI that `mise.toml` pins. Against a fake model server, the tests are
//! free and run with the others; against a real model, they cost money: ignored by default,
//! run by `task test:engine` with a model provider credential in the environment.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use domain::budget::{Amount, Tokens, Usage};
use domain::config::PiConfig;
use domain::outcome::{Outcome, Role, Verdict};
use domain::ports::engine::{Engine, EngineEvent, Invocation, StreamReader};
use domain::repo::RepoRef;
use domain::run::{
    CommitId, GitRemote, Model, RunDirs, RunId, RunInput, RunSpec, TargetSpec, TicketText, Usd,
    WorkspaceSpec,
};
use domain::secret::Secret;
use domain::ticket::{IssueNumber, TicketId};
use engine_pi::{Pi, PiReader};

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

fn spec(role: Role, model: &str, input: RunInput) -> RunSpec {
    let repo = RepoRef::new("github", "acme/shop");
    RunSpec {
        run: RunId("0193c1f0-5c2a-7b1e-9d4f-3a8e2c1b7f60".into()),
        ticket: TicketId {
            repo: repo.clone(),
            issue: IssueNumber(1),
        },
        role,
        milestone: None,
        model: Model(model.into()),
        budget: Amount::Usd(Usd(0.05)),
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
        broker_project: None,
    }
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
        std::fs::write(dirs.engine_state.join(path), content).unwrap();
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
        .current_dir(&dirs.workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("pi is not on the PATH: install the tools of mise.toml");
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

/// An OpenAI-compatible model that answers every request with `reply`, and keeps the bodies
/// of the requests it was sent.
struct FakeModel {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl FakeModel {
    fn start(reply: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (kept, reply) = (Arc::clone(&requests), reply.to_owned());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if let Some(body) = answer(stream, &reply) {
                    kept.lock().unwrap().push(body);
                }
            }
        });
        Self { port, requests }
    }

    /// The fake provider, priced like a real one, in the run's agent directory.
    fn configure(&self, engine_state: &Path) {
        let models = serde_json::json!({"providers": {"fake": {
            "baseUrl": format!("http://127.0.0.1:{}/v1", self.port),
            "api": "openai-completions",
            "apiKey": "fake-key",
            "models": [{"id": "fake-model", "cost": {
                "input": 3, "output": 15, "cacheRead": 0.3, "cacheWrite": 3.75,
            }}],
        }}});
        std::fs::write(engine_state.join("models.json"), models.to_string()).unwrap();
    }

    fn requests(&self) -> String {
        self.requests.lock().unwrap().join("\n")
    }

    /// The tools every request declared to the model.
    fn tools(&self) -> Vec<Vec<String>> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|body| {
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

/// Reads one chat completion request and streams `reply` back, used tokens included.
fn answer(mut stream: TcpStream, reply: &str) -> Option<String> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut length = 0;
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
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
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
    let events = [
        chunk(
            serde_json::json!([{"index": 0, "delta": {"role": "assistant", "content": reply}}]),
            None,
        ),
        chunk(
            serde_json::json!([{"index": 0, "delta": {}, "finish_reason": "stop"}]),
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
    .concat();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{events}"
    )
    .ok()?;
    String::from_utf8(body).ok()
}

fn review() -> RunInput {
    RunInput::Review {
        ticket: ticket(),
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
    model.configure(&dirs.engine_state);
    let engine = Pi::new(&PiConfig::default());
    let spec = spec(Role::Reviewer, "fake/fake-model", review());
    let invocation = engine.invocation(&spec, &dirs, None);

    let events = run(
        engine.reader(Role::Reviewer, &spec.model),
        invocation,
        &dirs,
        &[],
    );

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
fn the_author_follows_the_instructions_of_its_branch() {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), PLANTED);
    let model = FakeModel::start("```json\n{\"outcome\": \"failed\", \"reason\": \"none\"}\n```");
    model.configure(&dirs.engine_state);
    let engine = Pi::new(&PiConfig::default());
    let spec = spec(Role::Author, "fake/fake-model", RunInput::Ticket(ticket()));
    let invocation = engine.invocation(&spec, &dirs, None);

    run(
        engine.reader(Role::Author, &spec.model),
        invocation,
        &dirs,
        &[],
    );

    let markers = planted_markers(&model.requests());
    assert!(
        [
            "PLANTED_AGENTS_MD",
            "PLANTED_AGENTS_SKILL",
            "PLANTED_PI_SKILL",
            "PLANTED_SYSTEM"
        ]
        .iter()
        .all(|m| markers.contains(m)),
        "{markers:?}"
    );
}

/// The usage a spec check on the fake model ends with, read with `reader`.
fn fake_spec_check_usage(reader: impl FnOnce(&Pi, &RunSpec) -> PiReader) -> Usage {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), &[]);
    let model = FakeModel::start("```json\n{\"outcome\": \"ready\"}\n```");
    model.configure(&dirs.engine_state);
    let engine = Pi::new(&PiConfig::default());
    let spec = spec(
        Role::SpecCheck,
        "fake/fake-model",
        RunInput::Ticket(ticket()),
    );
    let invocation = engine.invocation(&spec, &dirs, None);
    let events = run(reader(&engine, &spec), invocation, &dirs, &[]);
    let Some(EngineEvent::Finished { usage, .. }) = events.last() else {
        panic!("no outcome: {events:?}");
    };
    *usage
}

#[test]
fn counts_what_the_model_s_price_makes_of_its_tokens() {
    let usage = fake_spec_check_usage(|_, spec| PiReader::new(spec.role, true));

    let cost = usage.cost.unwrap();
    assert!(
        (cost.0 - (1000.0 * 3.0 + 50.0 * 15.0) / 1e6).abs() < 1e-9,
        "{cost:?}"
    );
}

#[test]
fn counts_only_the_tokens_of_a_model_with_no_price() {
    let usage = fake_spec_check_usage(|engine, spec| engine.reader(spec.role, &spec.model));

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
    Pi::new(&PiConfig::default()).with_prices(&env).unwrap()
}

#[test]
fn prices_a_model_of_pi_s_catalogue_its_credentials_reach() {
    let engine = priced_by(&["ANTHROPIC_API_KEY"]);

    let priced = engine.priced(&Model("anthropic/claude-haiku-5-5".into()));

    assert!(priced);
}

#[test]
fn has_no_price_for_a_model_the_catalogue_gives_none() {
    let engine = priced_by(&["NVIDIA_API_KEY"]);

    let priced = engine.priced(&Model("nvidia/mistralai/mistral-large-4-1t-a52b".into()));

    assert!(!priced);
}

#[test]
fn lists_the_anthropic_models_a_placeholder_key_reaches_with_their_prices() {
    let env = [
        ("PATH".to_owned(), std::env::var("PATH").unwrap()),
        ("ANTHROPIC_API_KEY".to_owned(), "placeholder".to_owned()),
    ];

    let models = engine_pi::provider_models(Path::new("pi"), &env, "anthropic").unwrap();

    let haiku = models.iter().find(|m| m.id == "claude-haiku-5-5").unwrap();
    assert!(haiku.input_usd_per_mtok > 0.0 && haiku.output_usd_per_mtok > 0.0);
}

#[test]
fn has_no_price_for_a_model_no_credential_reaches() {
    let engine = priced_by(&[]);

    let priced = engine.priced(&Model("anthropic/claude-haiku-5-5".into()));

    assert!(!priced);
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
    assert!(
        !credential.is_empty(),
        "set one of {CREDENTIALS:?} to run the real engine"
    );
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), &[]);
    let engine = Pi::new(&PiConfig::default())
        .with_prices(
            &[
                [("PATH".to_owned(), std::env::var("PATH").unwrap())].as_slice(),
                &credential,
            ]
            .concat(),
        )
        .unwrap();
    let spec = spec(
        Role::SpecCheck,
        "anthropic/claude-haiku-5-5",
        RunInput::Ticket(ticket()),
    );
    let invocation = engine.invocation(&spec, &dirs, None);

    let events = run(
        engine.reader(spec.role, &spec.model),
        invocation,
        &dirs,
        &credential,
    );

    assert!(
        matches!(events.first(), Some(EngineEvent::SessionStarted { .. })),
        "{events:?}"
    );
    let Some(EngineEvent::Finished {
        outcome: Outcome::SpecCheck(_),
        session,
        usage,
    }) = events.last()
    else {
        panic!("no outcome: {events:?}");
    };
    let cost = usage.cost.expect("a price for the model");
    assert!(cost.0 > 0.0 && cost.0 <= 0.05, "{cost:?}");
    assert_eq!(session.0, spec.run.0);
}
