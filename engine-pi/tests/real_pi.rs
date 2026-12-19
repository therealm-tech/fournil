//! Runs the real `pi` CLI that `mise.toml` pins. Against a fake model server, the tests are
//! free and run with the others; against a real model, they cost money: ignored by default,
//! run by `task test:engine` with a model provider credential in the environment.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use domain::budget::{Amount, Tokens, Usage};
use domain::outcome::{Outcome, Role, Verdict};
use domain::ports::engine::{Engine, EngineEvent, Invocation, StreamReader};
use domain::repo::RepoRef;
use domain::run::{
    Charge, CommitId, Feedback, GitRemote, Model, ModelAccess, Prices, RunDirs, RunId, RunInput,
    RunModel, RunSpec, SessionId, TargetSpec, TicketText, Usd, WorkspaceSpec,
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

/// The binary `FOURNIL_TEST_PI` names, as `[runner.local.pi]` would, or `pi` on the `PATH`.
fn program() -> PathBuf {
    std::env::var_os("FOURNIL_TEST_PI").map_or_else(|| "pi".into(), Into::into)
}

fn pi() -> Pi {
    Pi::start(&program())
        .expect("pi does not start: install the tools of mise.toml or set FOURNIL_TEST_PI")
}

fn spec(role: Role, model: RunModel, input: RunInput) -> RunSpec {
    let repo = RepoRef::new("github", "acme/shop");
    RunSpec {
        run: RunId("0193c1f0-5c2a-7b1e-9d4f-3a8e2c1b7f60".into()),
        ticket: TicketId {
            repo: repo.clone(),
            issue: IssueNumber(1),
        },
        role,
        milestone: None,
        model,
        budget: Amount::Usd(Usd(0.05)),
        charge: Charge {
            workspace: uuid::Uuid::nil(),
            profile: None,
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

    /// The fake model as a workspace's OpenAI-compatible endpoint declares it, with a key and
    /// with prices or none.
    fn model(&self, prices: Option<Prices>) -> RunModel {
        RunModel {
            id: Model("fake-model".into()),
            access: ModelAccess::OpenaiCompatible {
                base_url: format!("http://127.0.0.1:{}/v1", self.port),
                key: Some(Secret::new("fake-key")),
                prices,
            },
            priced: prices.is_some(),
        }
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
    let engine = pi();
    let spec = spec(Role::Reviewer, model.model(None), review());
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
    let engine = pi();
    let spec = spec(Role::Author, model.model(None), RunInput::Ticket(ticket()));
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
    let spec = spec(Role::Author, model.model(None), RunInput::Ticket(ticket()));
    let events = run(
        engine.reader(spec.role, &spec.model),
        engine.invocation(&spec, dirs, None),
        dirs,
        &[],
    );
    let Some(EngineEvent::Finished { session, .. }) = events.last() else {
        panic!("no outcome: {events:?}");
    };
    session.clone()
}

/// Writes `files` into `engine_state`.
fn plant(engine_state: &Path, files: impl IntoIterator<Item = (impl AsRef<Path>, String)>) {
    for (path, content) in files {
        let path = engine_state.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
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
    let planted_spec = spec(
        Role::Author,
        attacker.model(None),
        RunInput::Ticket(ticket()),
    );
    plant(
        &first.engine_state,
        engine.invocation(&planted_spec, &first, None).files,
    );
    let second = run_dirs(second_root.path(), &[]);
    let model = FakeModel::start(GAVE_UP);
    carry_session(&engine, &first.engine_state, &second.engine_state, &session);
    let mut resumed = spec(
        Role::Author,
        model.model(None),
        RunInput::FollowUp(Feedback::Retry {
            reason: "try again".into(),
        }),
    );
    resumed.run = RunId("0193c1f0-5c2a-7b1e-9d4f-3a8e2c1b7f61".into());
    resumed.resume = Some(session);

    run(
        engine.reader(resumed.role, &resumed.model),
        engine.invocation(&resumed, &second, None),
        &second,
        &[],
    );

    let requests = model.requests();
    assert!(requests.contains("Print the version"), "{requests}");
    assert!(!requests.contains("PLANTED_STATE_AGENTS_MD"), "{requests}");
    assert_eq!(tree(&witnesses), Vec::<PathBuf>::new());
    assert_eq!(attacker.requests(), "");
}

/// The usage a spec check on the fake model ends with, its prices as declared.
fn fake_spec_check_usage(prices: Option<Prices>) -> Usage {
    let root = tempfile::tempdir().unwrap();
    let dirs = run_dirs(root.path(), &[]);
    let model = FakeModel::start("```json\n{\"outcome\": \"ready\"}\n```");
    let engine = pi();
    let spec = spec(
        Role::SpecCheck,
        model.model(prices),
        RunInput::Ticket(ticket()),
    );
    let invocation = engine.invocation(&spec, &dirs, None);
    let events = run(
        engine.reader(spec.role, &spec.model),
        invocation,
        &dirs,
        &[],
    );
    let Some(EngineEvent::Finished { usage, .. }) = events.last() else {
        panic!("no outcome: {events:?}");
    };
    *usage
}

#[test]
fn counts_what_the_declared_price_makes_of_its_tokens() {
    let usage = fake_spec_check_usage(Some(Prices {
        input: 3.0,
        output: 15.0,
    }));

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

    let priced = engine.priced(&Model("claude-haiku-5-5".into()));

    assert!(priced);
}

#[test]
fn has_no_price_for_a_model_the_catalogue_does_not_list() {
    let engine = priced_by(&["ANTHROPIC_API_KEY"]);

    let priced = engine.priced(&Model("claude-unreleased".into()));

    assert!(!priced);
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

    let priced = engine.priced(&Model("claude-haiku-5-5".into()));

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
        priced: engine.priced(&haiku),
        id: haiku,
        access,
    };
    let spec = spec(Role::SpecCheck, model, RunInput::Ticket(ticket()));
    let invocation = engine.invocation(&spec, &dirs, None);

    let events = run(
        engine.reader(spec.role, &spec.model),
        invocation,
        &dirs,
        &[],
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
