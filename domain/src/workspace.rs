//! The workspaces as `fournil standalone` reads them before each tick: which repository each one
//! holds, and the models and budgets its defaults and profiles give the tickets there.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use uuid::Uuid;

use crate::budget::Budget;
use crate::outcome::Role;
use crate::repo::RepoRef;

/// A model of one of the workspace's providers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub provider: Uuid,
    pub model: String,
}

/// What a ticket with no profile label runs with.
#[derive(Debug, Clone, PartialEq)]
pub struct Defaults {
    /// A model for every role.
    pub models: BTreeMap<Role, ModelChoice>,
    pub attempts: NonZeroU32,
    /// `None` for no limit.
    pub budget: Option<Budget>,
}

/// What a ticket whose label names it runs with.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    /// Some roles' models: the others follow the defaults.
    pub models: BTreeMap<Role, ModelChoice>,
    pub attempts: NonZeroU32,
    /// `None` for no limit.
    pub budget: Option<Budget>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    pub id: Uuid,
    /// `None` until a model is set for every role: no work starts without them.
    pub defaults: Option<Defaults>,
    pub profiles: BTreeMap<String, Profile>,
}

impl Workspace {
    /// The budget `id`, when the defaults or a profile pick it.
    #[must_use]
    pub fn budget(&self, id: Uuid) -> Option<&Budget> {
        let defaults = self.defaults.iter().filter_map(|d| d.budget.as_ref());
        let profiles = self.profiles.values().filter_map(|p| p.budget.as_ref());
        defaults.chain(profiles).find(|budget| budget.id == id)
    }
}

/// A workspace holding a repository, since it attached it last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stay {
    pub workspace: Uuid,
    pub since: jiff::Timestamp,
}

/// Every workspace that holds a repository, and which one holds each.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Directory {
    pub holders: BTreeMap<RepoRef, Stay>,
    pub workspaces: BTreeMap<Uuid, Workspace>,
}

impl Directory {
    /// The workspace that holds `repo` now.
    #[must_use]
    pub fn workspace_of(&self, repo: &RepoRef) -> Option<&Workspace> {
        self.holders
            .get(repo)
            .and_then(|stay| self.workspaces.get(&stay.workspace))
    }
}
