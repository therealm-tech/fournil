//! What fournil and `fournil gateway` exchange through the control API, the workspaces'
//! credentials included: none of these types derives `Debug`, so that none prints.

use domain::ports::gateway::GatewayAccess;
use domain::run::{Model, ModelAccess, Prices, Rates, RunModel, Tier, Usd};
use domain::secret::Secret;
use serde::{Deserialize, Serialize};

/// A run to let in.
#[derive(Serialize, Deserialize)]
pub(crate) struct Open {
    model: String,
    access: Access,
    prices: Option<WirePrices>,
    budget: Limit,
}

/// The most the run may spend. A missing or unreadable one is an error, never no limit: the
/// caller says `unlimited`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Limit {
    Unlimited,
    Usd(f64),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Access {
    AnthropicApiKey {
        key: String,
    },
    ClaudeSubscription {
        token: String,
    },
    OpenaiCompatible {
        base_url: String,
        key: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
struct WirePrices {
    rates: WireRates,
    tiers: Vec<WireTier>,
}

#[derive(Serialize, Deserialize)]
struct WireRates {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
}

#[derive(Serialize, Deserialize)]
struct WireTier {
    above: u64,
    rates: WireRates,
}

impl Open {
    pub(crate) fn new(model: &RunModel, budget: Option<Usd>) -> Self {
        let access = match &model.access {
            ModelAccess::AnthropicApiKey(key) => Access::AnthropicApiKey {
                key: key.expose().to_owned(),
            },
            ModelAccess::ClaudeSubscription(token) => Access::ClaudeSubscription {
                token: token.expose().to_owned(),
            },
            ModelAccess::OpenaiCompatible { base_url, key } => Access::OpenaiCompatible {
                base_url: base_url.clone(),
                key: key.as_ref().map(|key| key.expose().to_owned()),
            },
        };
        Self {
            model: model.id.0.clone(),
            access,
            prices: model.prices.as_ref().map(|prices| WirePrices {
                rates: prices.rates.into(),
                tiers: prices
                    .tiers
                    .iter()
                    .map(|tier| WireTier {
                        above: tier.above,
                        rates: tier.rates.into(),
                    })
                    .collect(),
            }),
            budget: budget.map_or(Limit::Unlimited, |usd| Limit::Usd(usd.0)),
        }
    }

    pub(crate) fn into_run(self) -> (RunModel, Option<Usd>) {
        let access = match self.access {
            Access::AnthropicApiKey { key } => ModelAccess::AnthropicApiKey(Secret::new(key)),
            Access::ClaudeSubscription { token } => {
                ModelAccess::ClaudeSubscription(Secret::new(token))
            }
            Access::OpenaiCompatible { base_url, key } => ModelAccess::OpenaiCompatible {
                base_url,
                key: key.map(Secret::new),
            },
        };
        let prices = self.prices.map(|prices| Prices {
            rates: prices.rates.into(),
            tiers: prices
                .tiers
                .into_iter()
                .map(|tier| Tier {
                    above: tier.above,
                    rates: tier.rates.into(),
                })
                .collect(),
        });
        let model = RunModel {
            id: Model(self.model),
            access,
            prices,
        };
        let budget = match self.budget {
            Limit::Unlimited => None,
            Limit::Usd(usd) => Some(Usd(usd)),
        };
        (model, budget)
    }
}

impl From<Rates> for WireRates {
    fn from(rates: Rates) -> Self {
        Self {
            input: rates.input,
            output: rates.output,
            cache_read: rates.cache_read,
            cache_write: rates.cache_write,
        }
    }
}

impl From<WireRates> for Rates {
    fn from(rates: WireRates) -> Self {
        Self {
            input: rates.input,
            output: rates.output,
            cache_read: rates.cache_read,
            cache_write: rates.cache_write,
        }
    }
}

/// A run let in: where it reaches its model, and its token.
#[derive(Serialize, Deserialize)]
pub(crate) struct Opened {
    base_url: String,
    token: String,
}

impl From<GatewayAccess> for Opened {
    fn from(access: GatewayAccess) -> Self {
        Self {
            base_url: access.base_url,
            token: access.token.expose().to_owned(),
        }
    }
}

impl From<Opened> for GatewayAccess {
    fn from(opened: Opened) -> Self {
        Self {
            base_url: opened.base_url,
            token: Secret::new(opened.token),
        }
    }
}

/// The usage the caller already knows of, in a query.
#[derive(Serialize, Deserialize)]
pub(crate) struct Known {
    pub(crate) tokens: u64,
    pub(crate) cost: Option<f64>,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn opened(budget: Option<Usd>) -> Value {
        let model = RunModel {
            id: Model("m".into()),
            access: ModelAccess::AnthropicApiKey(Secret::new("k")),
            prices: None,
        };
        serde_json::to_value(Open::new(&model, budget)).unwrap()
    }

    #[test]
    fn carries_a_budget_or_its_absence_across() {
        let budgets = [Some(Usd(2.5)), None];

        let read = budgets.map(|budget| {
            let open: Open = serde_json::from_value(opened(budget)).unwrap();
            open.into_run().1
        });

        assert_eq!(read, budgets);
    }

    #[test]
    fn refuses_a_run_that_says_nothing_readable_of_its_budget() {
        let mut absent = opened(None);
        absent.as_object_mut().unwrap().remove("budget");
        let unreadable = [Value::Null, json!({"usd": null}), json!({"tokens": 1000})];
        let bodies = unreadable.map(|budget| {
            let mut body = opened(None);
            body["budget"] = budget;
            body
        });

        let read = bodies
            .into_iter()
            .chain([absent])
            .map(|body| serde_json::from_value::<Open>(body).is_err());

        assert!(read.eq([true; 4]));
    }
}
