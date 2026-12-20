//! The models pi reaches with the credentials it is given, and their prices, asked of pi in RPC
//! mode.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use domain::run::{Prices, Rates, Tier};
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
    cost: ListedCost,
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "camelCase")]
struct Costs {
    #[serde(default)]
    input: f64,
    #[serde(default)]
    output: f64,
    #[serde(default)]
    cache_read: f64,
    #[serde(default)]
    cache_write: f64,
}

impl From<Costs> for Rates {
    fn from(costs: Costs) -> Self {
        Self {
            input: costs.input,
            output: costs.output,
            cache_read: costs.cache_read,
            cache_write: costs.cache_write,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tiered {
    input_tokens_above: u64,
    #[serde(flatten)]
    costs: Costs,
}

#[derive(Deserialize, Default)]
struct ListedCost {
    #[serde(flatten)]
    costs: Costs,
    #[serde(default)]
    tiers: Vec<Tiered>,
}

impl ListedCost {
    fn priced(&self) -> bool {
        self.costs.input > 0.0 || self.costs.output > 0.0
    }

    fn prices(&self) -> Prices {
        Prices {
            rates: self.costs.into(),
            tiers: self
                .tiers
                .iter()
                .map(|tier| Tier {
                    above: tier.input_tokens_above,
                    rates: tier.costs.into(),
                })
                .collect(),
        }
    }
}

/// A model pi lists, with its prices in US dollars per million tokens: zero for none.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedModel {
    pub id: String,
    pub input_usd_per_mtok: f64,
    pub output_usd_per_mtok: f64,
}

/// The prices of every model with one that pi reaches with `env` alone, by `provider/id`.
pub(crate) fn priced_models(
    program: &Path,
    env: &[(String, String)],
) -> Result<HashMap<String, Prices>, CatalogueError> {
    Ok(priced(listed(program, env)?))
}

fn priced(listings: Vec<Listing>) -> HashMap<String, Prices> {
    listings
        .into_iter()
        .filter(|model| model.cost.priced())
        .map(|model| {
            (
                format!("{}/{}", model.provider, model.id),
                model.cost.prices(),
            )
        })
        .collect()
}

/// Every model of `provider` that pi reaches with `env` alone, by id. With `PI_OFFLINE` set,
/// pi reads its own catalogue and sends `env`'s credentials nowhere.
///
/// # Errors
///
/// pi does not start, or answers no list of models.
pub fn provider_models(
    program: &Path,
    env: &[(String, String)],
    provider: &str,
) -> Result<Vec<ListedModel>, CatalogueError> {
    Ok(of_provider(listed(program, env)?, provider))
}

fn of_provider(listings: Vec<Listing>, provider: &str) -> Vec<ListedModel> {
    let mut models: Vec<ListedModel> = listings
        .into_iter()
        .filter(|model| model.provider == provider)
        .map(|model| ListedModel {
            id: model.id,
            input_usd_per_mtok: model.cost.costs.input,
            output_usd_per_mtok: model.cost.costs.output,
        })
        .collect();
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models
}

fn listed(program: &Path, env: &[(String, String)]) -> Result<Vec<Listing>, CatalogueError> {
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
    listings(&String::from_utf8_lossy(&output.stdout)).ok_or_else(|| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        CatalogueError::NoAnswer(stderr.trim().lines().last().unwrap_or_default().to_owned())
    })
}

/// The models of pi's answer, among the lines it prints.
fn listings(stdout: &str) -> Option<Vec<Listing>> {
    let listed = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Answer>(line).ok())
        .find(|answer| answer.id.as_deref() == Some(ANSWER) && answer.success)?
        .data?;
    Some(listed.models)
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

        let priced = listings(&stdout).map(priced);

        assert_eq!(
            priced,
            Some(HashMap::from([(
                "anthropic/claude-haiku-5-5".to_owned(),
                Prices {
                    rates: Rates {
                        input: 0.1,
                        output: 0.5,
                        cache_read: 0.01,
                        cache_write: 0.125,
                    },
                    tiers: Vec::new(),
                }
            )]))
        );
    }

    #[test]
    fn reads_the_tiers_of_a_price() {
        let stdout = r#"{"type":"response","id":"models","success":true,"data":{"models":[
            {"provider":"anthropic","id":"claude-long","cost":{"input":3,"output":15,"cacheRead":0.3,"cacheWrite":3.75,
             "tiers":[{"inputTokensAbove":200000,"input":6,"output":22.5,"cacheRead":0.6,"cacheWrite":7.5}]}}
        ]}}"#
            .replace('\n', "");

        let priced = listings(&stdout).map(priced).unwrap();

        assert_eq!(
            priced["anthropic/claude-long"].tiers,
            [Tier {
                above: 200_000,
                rates: Rates {
                    input: 6.0,
                    output: 22.5,
                    cache_read: 0.6,
                    cache_write: 7.5,
                },
            }]
        );
    }

    #[test]
    fn lists_the_models_of_one_provider_with_their_prices() {
        let stdout = r#"{"type":"response","id":"models","success":true,"data":{"models":[
            {"provider":"anthropic","id":"claude-opus-5-5","cost":{"input":4,"output":20}},
            {"provider":"openai","id":"gpt-5","cost":{"input":1,"output":8}},
            {"provider":"anthropic","id":"claude-haiku-5-5","cost":{"input":0.1,"output":0.5}}
        ]}}"#
            .replace('\n', "");
        let listed = listings(&stdout).unwrap();

        let models = of_provider(listed, "anthropic");

        assert_eq!(
            models,
            [
                ListedModel {
                    id: "claude-haiku-5-5".into(),
                    input_usd_per_mtok: 0.1,
                    output_usd_per_mtok: 0.5,
                },
                ListedModel {
                    id: "claude-opus-5-5".into(),
                    input_usd_per_mtok: 4.0,
                    output_usd_per_mtok: 20.0,
                },
            ]
        );
    }

    #[test]
    fn reads_the_answer_among_other_lines() {
        let stdout = "Warning: No models available.\n\
            {\"type\":\"response\",\"id\":\"models\",\"success\":true,\"data\":{\"models\":[]}}\n";

        let priced = listings(stdout).map(priced);

        assert_eq!(priced, Some(HashMap::new()));
    }

    #[test]
    fn has_nothing_without_an_answer() {
        let listed = listings("{\"type\":\"response\",\"id\":\"models\",\"success\":false}\n");

        assert!(listed.is_none());
    }
}
