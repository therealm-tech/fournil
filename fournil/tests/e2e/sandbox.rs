//! What a person does on a sandbox repository during a scenario, whatever its forge, and the
//! cleanup of everything a scenario created.

use std::future::Future;
use std::time::Duration;

use domain::config::ForgeConfig;
use domain::event::Ticket;
use domain::repo::ForgeId;

/// The sandbox's forge and repository, as fournil's configuration names them.
pub struct ForgeSection {
    pub id: ForgeId,
    pub config: ForgeConfig,
    pub path: String,
}

impl ForgeSection {
    /// The issue `issue` of the sandbox, as the events name it.
    pub fn ticket(&self, issue: u64) -> Ticket {
        Ticket {
            forge: self.id.0.clone(),
            repository: self.path.clone(),
            issue,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullState {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone)]
pub struct Pull {
    pub number: u64,
    pub state: PullState,
    pub url: String,
    pub body: String,
    pub merged_at: Option<jiff::Timestamp>,
}

#[derive(Debug, Clone)]
pub struct IssueView {
    pub open: bool,
    pub labels: Vec<String>,
}

impl IssueView {
    /// The ticket's state, the part of its `fournil::*` label after the prefix.
    pub fn state(&self) -> Option<&str> {
        self.labels.iter().find_map(|l| l.strip_prefix("fournil::"))
    }
}

/// What [`Sandbox::clean_up`] leaves behind, beside the commits merged on the default branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleanup {
    /// Nothing: milestones, issues, pull requests, releases and tags are removed.
    Nothing,
    /// The history: issues, pull requests and milestones are closed, releases and tags kept.
    History,
}

/// A person with write access to the sandbox, acting through the forge's API with their own
/// token, never fournil's. Everything it creates is recorded for [`Self::clean_up`].
pub trait Sandbox: Send + Sync + 'static {
    /// The forge fournil reaches the sandbox through, its credential written under `secrets`.
    fn forge(&self, secrets: &std::path::Path) -> ForgeSection;

    /// Opens a milestone and returns what [`Self::create_issue`] takes to file an issue in it.
    fn create_milestone(&self, title: &str) -> impl Future<Output = u64> + Send;

    fn create_issue(
        &self,
        title: &str,
        body: &str,
        milestone: u64,
    ) -> impl Future<Output = u64> + Send;

    fn add_label(&self, issue: u64, label: &str) -> impl Future<Output = ()> + Send;

    fn remove_labels(&self, issue: u64) -> impl Future<Output = ()> + Send;

    /// The issue's page, as a `Depends-on:` line names it.
    fn issue_url(&self, issue: u64) -> String;

    fn close_issue_not_planned(&self, issue: u64) -> impl Future<Output = ()> + Send;

    /// Closes the milestone [`Self::create_milestone`] returned.
    fn close_milestone(&self, milestone: u64) -> impl Future<Output = ()> + Send;

    fn issue(&self, issue: u64) -> impl Future<Output = IssueView> + Send;

    /// The bodies of the issue's comments, oldest first, system notes left out.
    fn comments(&self, issue: u64) -> impl Future<Output = Vec<String>> + Send;

    fn comment(&self, issue: u64, body: &str) -> impl Future<Output = ()> + Send;

    /// The pull request whose head is `branch`, whatever its state, recorded for the cleanup.
    fn pull_request(&self, branch: &str) -> impl Future<Output = Option<Pull>> + Send;

    /// Merges the pull request when the forge lets it: `false` while a check or a rule holds
    /// it back.
    fn try_merge(&self, number: u64) -> impl Future<Output = bool> + Send;

    fn close_pull(&self, number: u64) -> impl Future<Output = ()> + Send;

    /// The description of the release of `tag`, once there is one.
    fn release(&self, tag: &str) -> impl Future<Output = Option<String>> + Send;

    /// Why a scenario cannot start on the sandbox now: another one's tickets, pull requests or
    /// milestones still open, or a default branch whose CI is not green. Empty when it can.
    fn busy(&self) -> impl Future<Output = Vec<String>> + Send;

    /// Removes or closes everything the scenario created, ignoring what is already gone, and
    /// deletes its `fournil/*` branches. The commits merged on the default branch stay: it
    /// takes a pull request to change it.
    fn clean_up(&self, keep: Cleanup) -> impl Future<Output = ()> + Send;
}

pub const POLL: Duration = Duration::from_secs(15);

/// Polls `condition` every [`POLL`] until it gives a value, and fails the scenario once `limit`
/// has passed without one.
pub async fn wait_until<T, Fut>(
    what: &str,
    limit: Duration,
    mut condition: impl FnMut() -> Fut,
) -> T
where
    Fut: Future<Output = Option<T>>,
{
    let start = tokio::time::Instant::now();
    loop {
        if let Some(value) = condition().await {
            return value;
        }
        assert!(
            start.elapsed() < limit,
            "gave up after {limit:?} waiting for {what}"
        );
        tokio::time::sleep(POLL).await;
    }
}

pub fn setting(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!("{name} is not set: run the end-to-end tests with `task test:e2e`")
    })
}

pub fn setting_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

/// What a scenario created on the forge, for the cleanup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Created {
    Milestone(u64),
    Issue(u64),
    Pull {
        number: u64,
        branch: String,
    },
    /// A release and its tag.
    Release(String),
}

#[derive(Default)]
pub struct Ledger(std::sync::Mutex<Vec<Created>>);

impl Ledger {
    pub fn record(&self, created: Created) {
        let mut ledger = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !ledger.contains(&created) {
            ledger.push(created);
        }
    }

    pub fn take(&self) -> Vec<Created> {
        std::mem::take(
            &mut *self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}
