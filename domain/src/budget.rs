//! What a run uses, and the named budgets that bound it, in dollars.

use std::cmp::Ordering;
use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::run::Usd;

/// Every token a model read or wrote, its cache reads and writes included.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Tokens(pub u64);

impl std::ops::Add for Tokens {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }
}

impl std::iter::Sum for Tokens {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::default(), |a, b| a + b)
    }
}

/// What a run used: its tokens, always, and what they cost when its model has a price.
///
/// A cost of `None` is `n/a`, never zero: dollars and tokens are never added up.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub tokens: Tokens,
    pub cost: Option<Usd>,
}

impl Default for Usage {
    /// Nothing used, which costs nothing whatever the price.
    fn default() -> Self {
        Self {
            tokens: Tokens::default(),
            cost: Some(Usd::default()),
        }
    }
}

impl std::ops::Add for Usage {
    type Output = Self;

    /// The cost is `n/a` as soon as one side's is.
    fn add(self, other: Self) -> Self {
        Self {
            tokens: self.tokens + other.tokens,
            cost: self.cost.zip(other.cost).map(|(a, b)| a + b),
        }
    }
}

impl std::iter::Sum for Usage {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::default(), |a, b| a + b)
    }
}

impl Usage {
    /// Whether it used all of `budget`: never without one, always when its cost is `n/a`.
    #[must_use]
    pub fn spends(&self, budget: Option<Usd>) -> bool {
        budget.is_some_and(|budget| {
            self.cost
                .is_none_or(|used| used.partial_cmp(&budget) != Some(Ordering::Less))
        })
    }
}

/// How many attempts a ticket gets, unless its workspace's defaults or its profile say
/// otherwise.
pub const DEFAULT_ATTEMPTS: NonZeroU32 = NonZeroU32::new(4).unwrap();

/// A named budget of a workspace, in dollars, which its defaults and its profiles pick: those
/// that pick the same one share its day.
#[derive(Debug, Clone, PartialEq)]
pub struct Budget {
    pub id: Uuid,
    pub name: String,
    /// Covers every run of a ticket, whichever role it is.
    pub per_ticket: Option<Usd>,
    /// What every ticket counted against this budget spends together in a day, UTC.
    pub daily: Option<Usd>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn priced(tokens: u64, usd: f64) -> Usage {
        Usage {
            tokens: Tokens(tokens),
            cost: Some(Usd(usd)),
        }
    }

    fn unpriced(tokens: u64) -> Usage {
        Usage {
            tokens: Tokens(tokens),
            cost: None,
        }
    }

    #[test]
    fn adds_up_the_tokens_and_the_costs_of_priced_runs() {
        let runs = [priced(100, 0.5), priced(50, 0.25)];

        let total: Usage = runs.into_iter().sum();

        assert_eq!(total, priced(150, 0.75));
    }

    #[test]
    fn has_no_cost_once_one_run_has_no_price() {
        let runs = [priced(100, 0.5), unpriced(50)];

        let total: Usage = runs.into_iter().sum();

        assert_eq!(total, unpriced(150));
    }

    #[test]
    fn spends_a_budget_once_it_reaches_it() {
        let budget = Some(Usd(1.0));

        let spent = [0.99, 1.0, 1.01].map(|usd| priced(1, usd).spends(budget));

        assert_eq!(spent, [false, true, true]);
    }

    #[test]
    fn spends_a_budget_when_it_has_no_price() {
        let usage = unpriced(1);

        let spent = usage.spends(Some(Usd(10.0)));

        assert!(spent);
    }

    #[test]
    fn spends_a_budget_it_cannot_be_compared_with() {
        let usage = priced(1, 0.5);

        let spent = usage.spends(Some(Usd(f64::NAN)));

        assert!(spent);
    }

    #[test]
    fn never_spends_an_absent_budget() {
        let usages = [priced(1_000_000, 1000.0), unpriced(1_000_000)];

        let spent = usages.map(|usage| usage.spends(None));

        assert_eq!(spent, [false, false]);
    }
}
