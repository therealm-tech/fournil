//! Which models and budget a ticket runs with: its workspace's defaults, or the profile that
//! its one counted `fournil::profile::<name>` label names. Read again before each attempt.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU32;

use domain::budget::Budget;
use domain::lifecycle::Trigger;
use domain::outcome::Role;
use domain::run::{Charge, Usd};
use domain::ticket::Issue;
use domain::workspace::{Defaults, ModelChoice, Workspace};

/// What a ticket's next run takes from its workspace.
#[derive(Debug, Clone, Copy)]
pub struct Plan<'w> {
    pub workspace: &'w Workspace,
    defaults: &'w Defaults,
    /// `None` for the defaults.
    pub profile: Option<&'w str>,
    profile_models: Option<&'w BTreeMap<Role, ModelChoice>>,
    pub attempts: NonZeroU32,
    /// `None` for no limit.
    pub budget: Option<&'w Budget>,
}

impl<'w> Plan<'w> {
    /// The model of `role`: the profile's when it sets one, the defaults' otherwise.
    #[must_use]
    pub fn model(&self, role: Role) -> Option<&'w ModelChoice> {
        let own = self.profile_models.and_then(|models| models.get(&role));
        own.or_else(|| self.defaults.models.get(&role))
    }

    /// The most every run of the ticket may spend together, whichever role it is.
    #[must_use]
    pub fn per_ticket(&self) -> Option<Usd> {
        self.budget.and_then(|budget| budget.per_ticket)
    }

    /// What every run of the ticket counts against, whichever role it is.
    #[must_use]
    pub fn charge(&self) -> Charge {
        Charge {
            workspace: self.workspace.id,
            profile: self.profile.map(str::to_owned),
            budget: self.budget.map(|budget| budget.id),
        }
    }
}

/// Why the labels name no profile the ticket can run with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unresolved {
    /// The counted labels, by name.
    Conflict(Vec<String>),
    Unknown(String),
}

impl Unresolved {
    #[must_use]
    pub fn trigger(&self) -> Trigger {
        match self {
            Self::Conflict(_) => Trigger::ProfileLabelsConflict,
            Self::Unknown(_) => Trigger::UnknownProfile,
        }
    }
}

impl fmt::Display for Unresolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict(names) => write!(
                f,
                "the issue carries several profile labels set by a maintainer ({}): keep one",
                names.join(", ")
            ),
            Self::Unknown(name) => write!(f, "the workspace has no profile `{name}`"),
        }
    }
}

/// The plan of `issue` in `workspace`: the defaults with no counted profile label, the profile
/// its one counted label names. A label someone without triage access applied last counts as
/// absent.
///
/// # Errors
///
/// Two counted labels or more, or one naming no profile of the workspace.
pub fn resolve<'w>(
    workspace: &'w Workspace,
    defaults: &'w Defaults,
    issue: &Issue,
) -> Result<Plan<'w>, Unresolved> {
    let counted: BTreeSet<&str> = issue
        .profile_labels
        .iter()
        .filter(|label| label.counts())
        .map(|label| label.name.as_str())
        .collect();
    let mut names = counted.iter();
    let name = match (names.next(), names.next()) {
        (None, _) => {
            return Ok(Plan {
                workspace,
                defaults,
                profile: None,
                profile_models: None,
                attempts: defaults.attempts,
                budget: defaults.budget.as_ref(),
            });
        }
        (Some(name), None) => *name,
        _ => {
            return Err(Unresolved::Conflict(
                counted.iter().map(|name| (*name).to_owned()).collect(),
            ));
        }
    };
    let (name, profile) = workspace
        .profiles
        .get_key_value(name)
        .ok_or_else(|| Unresolved::Unknown(name.to_owned()))?;
    Ok(Plan {
        workspace,
        defaults,
        profile: Some(name),
        profile_models: Some(&profile.models),
        attempts: profile.attempts,
        budget: profile.budget.as_ref(),
    })
}
