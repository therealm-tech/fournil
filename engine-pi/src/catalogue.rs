//! The models pi reaches with the credentials it is given, and which of them have a price,
//! asked of pi in RPC mode.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::OFFLINE;

const ANSWER: &str = "models";

#[derive(Debug, thiserror::Error)]
pub enum CatalogueError {
    #[error("cannot run `{}` to read its models", program.display())]
    Run {
        program: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("pi listed no models: {0}")]
    NoAnswer(String),
}

#[derive(Deserialize)]
struct Answer {
    id: Option<String>,
    #[serde(default)]
    success: bool,
    data: Option<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    models: Vec<Listing>,
}

#[derive(Deserialize)]
struct Listing {
    provider: String,
    id: String,
    #[serde(default)]
    cost: Prices,
}

#[derive(Deserialize, Default)]
struct Prices {
    #[serde(default)]
    input: f64,
    #[serde(default)]
    output: f64,
}

/// The `provider/id` of every model with a price that pi reaches with `env` alone.
pub(crate) fn priced_models(
    program: &Path,
    env: &[(String, String)],
) -> Result<HashSet<String>, CatalogueError> {
    let run_error = |source| CatalogueError::Run {
        program: program.to_owned(),
        source,
    };
    let home = tempfile::tempdir().map_err(run_error)?;
    let mut child = Command::new(program)
        .args(["--mode", "rpc", "--no-session", "--agent-dir"])
        .arg(home.path())
        .current_dir(home.path())
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .env("HOME", home.path())
        .env(OFFLINE, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(run_error)?;
    // pi answers, then exits once its standard input closes.
    if let Some(mut stdin) = child.stdin.take() {
        writeln!(
            stdin,
            r#"{{"type":"get_available_models","id":"{ANSWER}"}}"#
        )
        .map_err(run_error)?;
    }
    let output = child.wait_with_output().map_err(run_error)?;
    priced(&String::from_utf8_lossy(&output.stdout)).ok_or_else(|| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        CatalogueError::NoAnswer(stderr.trim().lines().last().unwrap_or_default().to_owned())
    })
}

/// The priced models of pi's answer, among the lines it prints.
fn priced(stdout: &str) -> Option<HashSet<String>> {
    let listed = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Answer>(line).ok())
        .find(|answer| answer.id.as_deref() == Some(ANSWER) && answer.success)?
        .data?;
    Some(
        listed
            .models
            .into_iter()
            .filter(|model| model.cost.input > 0.0 || model.cost.output > 0.0)
            .map(|model| format!("{}/{}", model.provider, model.id))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_models_with_a_price() {
        let stdout = r#"{"type":"response","command":"get_available_models","id":"models","success":true,"data":{"models":[
            {"provider":"anthropic","id":"claude-haiku-5-5","cost":{"input":0.1,"output":0.5,"cacheRead":0.01,"cacheWrite":0.125}},
            {"provider":"nvidia","id":"mistralai/mistral-large-4-1t-a52b","cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}}
        ]}}"#
            .replace('\n', "");

        let priced = priced(&stdout);

        assert_eq!(
            priced,
            Some(HashSet::from(["anthropic/claude-haiku-5-5".to_owned()]))
        );
    }

    #[test]
    fn reads_the_answer_among_other_lines() {
        let stdout = "Warning: No models available.\n\
            {\"type\":\"response\",\"id\":\"models\",\"success\":true,\"data\":{\"models\":[]}}\n";

        let priced = priced(stdout);

        assert_eq!(priced, Some(HashSet::new()));
    }

    #[test]
    fn has_nothing_without_an_answer() {
        let priced = priced("{\"type\":\"response\",\"id\":\"models\",\"success\":false}\n");

        assert_eq!(priced, None);
    }
}
