//! What a person does on a sandbox repository during a scenario, whatever its forge, and the
//! cleanup of everything a scenario created.

use std::future::Future;
use std::time::Duration;

use domain::connection::ConnectionKind;
use domain::event::Ticket;
use domain::repo::RepoRef;
use domain::secret::Secret;

/// The sandbox's repository, and the connection a workspace reaches it through.
pub struct Reach {
    pub repo: RepoRef,
    pub kind: ConnectionKind,
    pub url: String,
    pub app: Option<u64>,
    pub credential: Secret,
}

impl Reach {
    /// The issue `issue` of the sandbox, as the events name it.
    pub fn ticket(&self, issue: u64) -> Ticket {
        Ticket {
            forge: self.repo.forge.0.clone(),
            repository: self.repo.path.clone(),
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

/// A person with write access to the sandbox, acting through the forge's API with their own
/// token, never fournil's. Everything it creates is recorded and removed by [`Self::clean_up`].
pub trait Sandbox: Send + Sync + 'static {
    /// How fournil reaches the sandbox.
    fn reach(&self) -> Reach;

    fn create_issue(&self, title: &str, body: &str) -> impl Future<Output = u64> + Send;

    fn add_label(&self, issue: u64, label: &str) -> impl Future<Output = ()> + Send;

    fn remove_labels(&self, issue: u64) -> impl Future<Output = ()> + Send;

    fn issue(&self, issue: u64) -> impl Future<Output = IssueView> + Send;

    /// The bodies of the issue's comments, oldest first, system notes left out.
    fn comments(&self, issue: u64) -> impl Future<Output = Vec<String>> + Send;

    fn comment(&self, issue: u64, body: &str) -> impl Future<Output = ()> + Send;

    /// The pull request whose head is `branch`, whatever its state, recorded for the cleanup.
    fn pull_request(&self, branch: &str) -> impl Future<Output = Option<Pull>> + Send;

    /// Merges the pull request when the forge lets it: `false` while a check or a rule holds
    /// it back.
    fn try_merge(&self, number: u64) -> impl Future<Output = bool> + Send;

    /// Removes or closes everything the scenario created, ignoring what is already gone. The
    /// commits merged on the default branch stay: it takes a pull request to change it.
    fn clean_up(&self) -> impl Future<Output = ()> + Send;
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
    Issue(u64),
    Pull { number: u64, branch: String },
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
