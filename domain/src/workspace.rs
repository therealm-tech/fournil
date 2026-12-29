//! The workspaces as the scheduler reads them before each tick: which repository each one
//! holds, and the models and budgets its defaults and profiles give the tickets there.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use uuid::Uuid;

use crate::budget::Budget;
use crate::outcome::Role;
use crate::repo::RepoRef;
use crate::repository::RepositorySettings;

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

/// Whose quota the runs of a workspace count in: every workspace of one creator shares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    /// The user who created the workspace, or the workspace itself when that account is gone.
    pub holder: Uuid,
    /// The holder's exception; `None` for the default of the instance.
    pub concurrent_runs: Option<NonZeroU32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    pub id: Uuid,
    pub quota: Quota,
    /// The repositories of each project, managed or context: their tickets share facts and may
    /// depend on one another, and their agents read them all.
    pub projects: BTreeMap<Uuid, BTreeSet<RepoRef>>,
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

    /// The projects `repo` is in.
    pub fn projects_of(&self, repo: &RepoRef) -> impl Iterator<Item = Uuid> {
        self.projects
            .iter()
            .filter(move |(_, repositories)| repositories.contains(repo))
            .map(|(project, _)| *project)
    }

    /// Every repository of the projects `repo` is in, itself included.
    #[must_use]
    pub fn beside(&self, repo: &RepoRef) -> BTreeSet<&RepoRef> {
        self.projects
            .values()
            .filter(|repositories| repositories.contains(repo))
            .flatten()
            .collect()
    }
}

/// A workspace holding a repository, since it attached it last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stay {
    pub workspace: Uuid,
    pub since: jiff::Timestamp,
}

/// A repository a workspace manages now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Managed {
    pub stay: Stay,
    /// Whether the connection it is reached through serves.
    pub connected: bool,
    pub settings: RepositorySettings,
    /// The workspace's sensitive paths, read at the same instant as the settings: a glob moved
    /// from one list to the other is always in one.
    pub workspace_paths: Vec<String>,
}

/// Every workspace that holds a repository, and which one manages each.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Directory {
    pub repositories: BTreeMap<RepoRef, Managed>,
    pub workspaces: BTreeMap<Uuid, Workspace>,
}

impl Directory {
    /// The workspace that manages `repo` now.
    #[must_use]
    pub fn workspace_of(&self, repo: &RepoRef) -> Option<&Workspace> {
        let managed = self.repositories.get(repo)?;
        self.workspaces.get(&managed.stay.workspace)
    }

    /// Whether `workspace` manages `repo` now.
    #[must_use]
    pub fn manages(&self, workspace: Uuid, repo: &RepoRef) -> bool {
        self.repositories
            .get(repo)
            .is_some_and(|managed| managed.stay.workspace == workspace)
    }

    /// The repositories `workspace` manages now.
    pub fn managed_by(&self, workspace: Uuid) -> impl Iterator<Item = &RepoRef> {
        self.repositories
            .iter()
            .filter(move |(_, managed)| managed.stay.workspace == workspace)
            .map(|(repo, _)| repo)
    }
}
