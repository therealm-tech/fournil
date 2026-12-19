//! What a run uses, and the unit a budget counts it in: dollars or tokens.

use std::fmt;
use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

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
    /// The usage counted in `unit`: `None` in dollars when its cost is `n/a`.
    #[must_use]
    pub fn in_unit(&self, unit: Unit) -> Option<Amount> {
        match unit {
            Unit::Usd => self.cost.map(Amount::Usd),
            Unit::Tokens => Some(Amount::Tokens(self.tokens)),
        }
    }

    /// Whether it used all of `budget`, or cannot be counted in its unit.
    #[must_use]
    pub fn spends(&self, budget: Amount) -> bool {
        self.in_unit(budget.unit())
            .is_none_or(|used| budget.minus(used).is_spent())
    }
}

/// What a budget counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    #[default]
    Usd,
    Tokens,
}

impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Usd => "dollars",
            Self::Tokens => "tokens",
        })
    }
}

/// An amount of a budget, in its unit. The amounts of one budget all share its unit, so two
/// amounts are only ever combined in the same unit.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Amount {
    Usd(Usd),
    Tokens(Tokens),
}

impl Amount {
    #[must_use]
    pub fn unit(self) -> Unit {
        match self {
            Self::Usd(_) => Unit::Usd,
            Self::Tokens(_) => Unit::Tokens,
        }
    }

    /// Nothing, in `unit`.
    #[must_use]
    pub fn zero(unit: Unit) -> Self {
        match unit {
            Unit::Usd => Self::Usd(Usd::default()),
            Unit::Tokens => Self::Tokens(Tokens::default()),
        }
    }

    /// # Panics
    ///
    /// When the two amounts are in different units.
    #[must_use]
    pub fn plus(self, other: Self) -> Self {
        match (self, other) {
            (Self::Usd(a), Self::Usd(b)) => Self::Usd(a + b),
            (Self::Tokens(a), Self::Tokens(b)) => Self::Tokens(a + b),
            _ => panic!("{self} and {other} are in different units"),
        }
    }

    /// What is left of `self` once `other` is taken out: down to zero tokens, below zero
    /// dollars.
    ///
    /// # Panics
    ///
    /// When the two amounts are in different units.
    #[must_use]
    pub fn minus(self, other: Self) -> Self {
        match (self, other) {
            (Self::Usd(a), Self::Usd(b)) => Self::Usd(a - b),
            (Self::Tokens(a), Self::Tokens(b)) => Self::Tokens(Tokens(a.0.saturating_sub(b.0))),
            _ => panic!("{self} and {other} are in different units"),
        }
    }

    /// The smaller of the two.
    ///
    /// # Panics
    ///
    /// When the two amounts are in different units.
    #[must_use]
    pub fn min(self, other: Self) -> Self {
        if self.minus(other).is_spent() {
            self
        } else {
            other
        }
    }

    /// Whether nothing is left.
    #[must_use]
    pub fn is_spent(self) -> bool {
        match self {
            Self::Usd(usd) => usd.0 <= 0.0,
            Self::Tokens(tokens) => tokens.0 == 0,
        }
    }

    /// The amount as a JSON number: dollars with a fraction, tokens whole.
    #[must_use]
    pub fn number(self) -> serde_json::Number {
        match self {
            Self::Usd(usd) => {
                serde_json::Number::from_f64(usd.0).unwrap_or_else(|| serde_json::Number::from(0))
            }
            Self::Tokens(tokens) => serde_json::Number::from(tokens.0),
        }
    }
}

impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usd(usd) => write!(f, "${:.2}", usd.0),
            Self::Tokens(tokens) => write!(f, "{} tokens", tokens.0),
        }
    }
}

/// What a ticket may spend, its amounts all in `unit`: every run of the ticket counts in it,
/// whichever role it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Budget {
    pub unit: Unit,
    /// Covers every attempt at a ticket.
    pub per_ticket: Amount,
    pub attempts: NonZeroU32,
    /// What the tickets counted against this budget spend together in a day, UTC.
    pub daily: Option<Amount>,
    /// What the tickets counted against this budget spend together in one milestone.
    pub per_milestone: Option<Amount>,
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
    fn counts_an_unpriced_usage_in_tokens() {
        let usage = unpriced(150);

        let amounts = [Unit::Tokens, Unit::Usd].map(|unit| usage.in_unit(unit));

        assert_eq!(amounts, [Some(Amount::Tokens(Tokens(150))), None]);
    }

    #[test]
    fn spends_a_budget_once_it_reaches_it() {
        let budget = Amount::Tokens(Tokens(1000));

        let spent = [999, 1000, 1001].map(|tokens| unpriced(tokens).spends(budget));

        assert_eq!(spent, [false, true, true]);
    }

    #[test]
    fn spends_a_dollar_budget_when_it_has_no_price() {
        let usage = unpriced(1);

        let spent = usage.spends(Amount::Usd(Usd(10.0)));

        assert!(spent);
    }

    #[test]
    fn leaves_no_tokens_below_zero() {
        let left = Amount::Tokens(Tokens(100)).minus(Amount::Tokens(Tokens(150)));

        assert_eq!(left, Amount::Tokens(Tokens(0)));
    }

    #[test]
    fn writes_tokens_as_a_whole_number_and_dollars_with_a_fraction() {
        let numbers = [Amount::Tokens(Tokens(2_000_000)), Amount::Usd(Usd(10.0))]
            .map(|a| serde_json::to_string(&a.number()).unwrap());

        assert_eq!(numbers, ["2000000", "10.0"]);
    }
}
