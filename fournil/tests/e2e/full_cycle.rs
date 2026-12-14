//! The full cycle: one fournil project across both sandboxes, four tickets and three releases,
//! judged from its event log once it is over. `task test:e2e:full` plays it.

mod report;
mod story;
mod verdict;

use std::any::Any;
use std::path::Path;
use std::sync::Arc;

use crate::fournil::tell;
use crate::github::Github;
use crate::gitlab::Gitlab;
use crate::sandbox::{Cleanup, Sandbox};
use story::Story;

/// Refuses to start when a credential or a tool is missing, or a sandbox is in use or its
/// default branch's CI is not green: nothing is created then.
async fn preflight(github: &Github, gitlab: &Gitlab) {
    let mut missing = Vec::new();
    if !github.private_key_file().is_file() {
        missing.push(format!(
            "the GitHub App's private key, {}",
            github.private_key_file().display()
        ));
    }
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if !set("CLAUDE_CODE_OAUTH_TOKEN") && !set("ANTHROPIC_API_KEY") {
        missing.push("CLAUDE_CODE_OAUTH_TOKEN or ANTHROPIC_API_KEY".to_owned());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for tool in ["git", "mise", "claude"] {
        if !std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()) {
            missing.push(format!("{tool} on the PATH"));
        }
    }
    let (hub, lab) = tokio::join!(github.busy(), gitlab.busy());
    let refused: Vec<_> = missing
        .into_iter()
        .map(|m| format!("missing {m}"))
        .chain(hub)
        .chain(lab)
        .collect();
    assert!(
        refused.is_empty(),
        "the full cycle cannot start:\n- {}",
        refused.join("\n- ")
    );
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_else(|| "a panic with no message".to_owned())
}

async fn clean_up(github: &Github, gitlab: &Gitlab) {
    tokio::join!(
        github.clean_up(Cleanup::History),
        gitlab.clean_up(Cleanup::History)
    );
}

pub async fn play() {
    let github = Arc::new(Github::from_env());
    let gitlab = Arc::new(Gitlab::from_env());
    preflight(&github, &gitlab).await;
    let dir = tempfile::Builder::new()
        .prefix("fournil-full-cycle-")
        .tempdir()
        .unwrap()
        .keep();
    let secrets = tempfile::tempdir().unwrap();
    let set_up = tokio::spawn({
        let (github, gitlab) = (Arc::clone(&github), Arc::clone(&gitlab));
        let (dir, secrets) = (dir.clone(), secrets.path().to_owned());
        async move { Story::set_up(github, gitlab, &dir, &secrets, crate::unique()).await }
    })
    .await;
    let story = match set_up {
        Ok(story) => Arc::new(story),
        Err(error) => {
            clean_up(&github, &gitlab).await;
            tell(&format!(
                "fournil's state and log are kept in {}",
                dir.display()
            ));
            std::panic::resume_unwind(error.into_panic());
        }
    };

    let outcome = tokio::spawn({
        let story = Arc::clone(&story);
        async move { story.play().await }
    })
    .await;

    let aborted = outcome.err().map(|e| match e.try_into_panic() {
        Ok(panic) => panic_message(&*panic),
        Err(e) => e.to_string(),
    });
    let seen = story.end(aborted).await;
    let log = story.log();
    let verdict = verdict::judge(&log, &seen);
    let report = write_report(
        story.state_dir(),
        &report::render(&log, &seen, &verdict),
        &seen,
    );
    tell(&format!("the full cycle's report: {}", report.display()));
    clean_up(&github, &gitlab).await;
    assert!(
        verdict.failures.is_empty(),
        "the full cycle failed:\n- {}",
        verdict.failures.join("\n- ")
    );
}

/// Writes `report.md` and what the story saw beside the event log, which the offline tests
/// take as their fixture.
fn write_report(state_dir: &Path, report: &str, seen: &story::Observations) -> std::path::PathBuf {
    std::fs::create_dir_all(state_dir).unwrap();
    std::fs::write(
        state_dir.join("observations.json"),
        serde_json::to_string_pretty(seen).unwrap(),
    )
    .unwrap();
    let path = state_dir.join("report.md");
    std::fs::write(&path, report).unwrap();
    path
}
