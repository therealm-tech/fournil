//! Runs the real `claude` CLI, which costs money: ignored by default, run by
//! `task test:engine` with a model provider credential in the environment.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use domain::budget::Amount;
use domain::config::ClaudeCodeConfig;
use domain::outcome::{Outcome, Role};
use domain::ports::engine::{Engine, EngineEvent};
use domain::repo::RepoRef;
use domain::run::{
    CommitId, GitRemote, Model, RunDirs, RunId, RunInput, RunSpec, TargetSpec, TicketText, Usd,
    WorkspaceSpec,
};
use domain::secret::Secret;
use domain::ticket::{IssueNumber, TicketId};
use engine_claude_code::ClaudeCode;

/// The credentials Claude Code reads, one of which the test needs.
const CREDENTIALS: &[&str] = &["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"];
const MODEL: &str = "claude-haiku-5-5";
const BUDGET: Usd = Usd(0.05);

fn spec() -> RunSpec {
    let repo = RepoRef::new("github", "acme/shop");
    RunSpec {
        run: RunId("real".into()),
        ticket: TicketId {
            repo: repo.clone(),
            issue: IssueNumber(1),
        },
        role: Role::SpecCheck,
        milestone: None,
        model: Model(MODEL.into()),
        budget: Amount::Usd(BUDGET),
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
        input: RunInput::Ticket(TicketText {
            title: "Print the version".into(),
            body: "`shop --version` prints `shop 1.0.0` and exits with 0.\n\n\
                   Acceptance: running `shop --version` prints exactly `shop 1.0.0`."
                .into(),
        }),
        broker_project: None,
    }
}

#[test]
#[ignore = "runs the real claude CLI, which costs money"]
fn a_spec_check_ends_with_an_outcome_within_its_budget() {
    let credential: Vec<_> = CREDENTIALS
        .iter()
        .filter_map(|name| Some((*name, std::env::var(name).ok()?)))
        .collect();
    assert!(
        !credential.is_empty(),
        "set one of {CREDENTIALS:?} to run the real engine"
    );
    let dir = tempfile::tempdir().unwrap();
    let dirs = RunDirs {
        workspace: dir.path().join("workspace"),
        engine_state: dir.path().join("engine"),
        mirrors: dir.path().join("mirrors"),
    };
    for d in [&dirs.workspace, &dirs.engine_state, &dirs.mirrors] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(dirs.mirrors.join("catalogue.json"), "[]").unwrap();
    let engine = ClaudeCode::new(&ClaudeCodeConfig::default());
    let invocation = engine.invocation(&spec(), &dirs, None);
    let mut child = Command::new(&invocation.program)
        .args(&invocation.args)
        .env_clear()
        .envs(
            ["PATH", "HOME"]
                .iter()
                .filter_map(|n| Some((*n, std::env::var(n).ok()?))),
        )
        .envs(credential)
        .envs(invocation.env)
        .current_dir(&dirs.workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(invocation.stdin.unwrap().as_bytes())
        .unwrap();

    let events: Vec<_> = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .filter_map(|line| engine.read_line(Role::SpecCheck, &line.unwrap()).unwrap())
        .collect();

    child.wait().unwrap();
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
    let cost = usage.cost.unwrap_or_default();
    assert!(cost.0 > 0.0 && cost <= BUDGET, "{usage:?}");
    assert!(usage.tokens.0 > 0, "{usage:?}");
    let transcripts = std::fs::read_dir(dirs.engine_state.join("projects")).unwrap();
    let transcript = format!("{}.jsonl", session.0);
    assert!(
        transcripts
            .flatten()
            .any(|project| project.path().join(&transcript).exists()),
        "the transcript is not in the run's engine state"
    );
}
