use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use domain::outcome::Verdict;
use domain::ports::PortResult;
use domain::ports::forge::{CiFailure, PullRequest, PullRequestDraft, PullRequestId};
use domain::repo::RepoRef;
use domain::repository::Usage;
use domain::run::{CommitId, GitRemote, RunId};
use domain::ticket::{Comment, DependencyStatus, Issue, TicketDraft, TicketId, TicketState};
use sqlx::PgPool;
use store_postgres::testing::{as_component, attach};
use tokio::task::LocalSet;

use super::*;
use crate::testing;

mockall::mock! {
    Forge {}

    impl Tickets for Forge {
        fn tracked_issues(&self, repo: &RepoRef) -> impl Future<Output = PortResult<Vec<Issue>>> + Send;
        fn dependency(&self, target: &TicketId) -> impl Future<Output = PortResult<DependencyStatus>> + Send;
        fn set_state(&self, ticket: &TicketId, state: TicketState) -> impl Future<Output = PortResult<()>> + Send;
        fn comment(&self, ticket: &TicketId, body: &str) -> impl Future<Output = PortResult<Comment>> + Send;
        fn comments(&self, ticket: &TicketId, since: Option<jiff::Timestamp>) -> impl Future<Output = PortResult<Vec<Comment>>> + Send;
        fn close(&self, ticket: &TicketId) -> impl Future<Output = PortResult<()>> + Send;
        fn create(&self, draft: &TicketDraft) -> impl Future<Output = PortResult<TicketId>> + Send;
    }

    impl ChangeRequests for Forge {
        fn remote(&self, repo: &RepoRef) -> impl Future<Output = PortResult<GitRemote>> + Send;
        fn pull_request(&self, ticket: &TicketId) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
        fn open_pull_request(&self, ticket: &TicketId, draft: &PullRequestDraft) -> impl Future<Output = PortResult<PullRequest>> + Send;
        fn ci_failures(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<Vec<CiFailure>>> + Send;
        fn rerun_ci(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<()>> + Send;
        fn post_verdict(&self, pull_request: &PullRequestId, run: &RunId, verdict: &Verdict) -> impl Future<Output = PortResult<()>> + Send;
        fn enable_auto_merge(&self, pull_request: &PullRequestId, head: &CommitId) -> impl Future<Output = PortResult<()>> + Send;
        fn disable_auto_merge(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<bool>> + Send;
    }
}

const NAMES: [&str; 4] = ["a", "b", "c", "d"];

/// A database where each repository of [`NAMES`] is managed by a workspace of its own.
async fn a_workspace_each(pool: &PgPool) {
    for name in NAMES {
        let id = testing::workspace(pool, name).await.id;
        let repo = RepoRef::new("github.com", &format!("acme/{name}"));
        attach(pool, id, &repo, Usage::Managed, jiff::Timestamp::now()).await;
    }
}

fn config() -> OperatorConfig {
    let mut config = testing::parse(&testing::minimal_config(
        "/var/lib/fournil".as_ref(),
        "unused",
    ));
    config.timing.poll_interval = Duration::from_millis(50);
    config
}

type Reads = Arc<Mutex<Vec<String>>>;

/// A puller that runs until its token is cancelled, and the repositories it read.
async fn started(pool: &PgPool) -> (CancellationToken, tokio::task::JoinHandle<()>, Reads) {
    let reads = Reads::default();
    let written = Arc::clone(&reads);
    let mut forge = MockForge::new();
    forge.expect_tracked_issues().returning(move |repo| {
        written.lock().unwrap().push(repo.path.clone());
        Box::pin(async { Ok(vec![]) })
    });
    let database = Database::from_pool(as_component(pool, Component::Puller).await);
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    let task = tokio::task::spawn_local(async move {
        let config = config();
        let holdings = Forges::new(
            database.clone(),
            None,
            config.allowed_hosts.clone(),
            Refusals::default(),
        );
        serve(&database, forge, holdings, &config, &stop)
            .await
            .unwrap();
    });
    (shutdown, task, reads)
}

/// The repositories read from now on, once a few passes went by.
async fn next_reads(reads: &[&Reads]) -> Vec<BTreeSet<String>> {
    tokio::time::sleep(Duration::from_secs(1)).await;
    for reads in reads {
        reads.lock().unwrap().clear();
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    reads
        .iter()
        .map(|reads| reads.lock().unwrap().iter().cloned().collect())
        .collect()
}

fn paths() -> BTreeSet<String> {
    NAMES.iter().map(|name| format!("acme/{name}")).collect()
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn two_pullers_read_each_workspace_once(pool: PgPool) {
    LocalSet::new()
        .run_until(async {
            a_workspace_each(&pool).await;
            let (_first, _, of_first) = started(&pool).await;
            let (_second, _, of_second) = started(&pool).await;

            let reads = next_reads(&[&of_first, &of_second]).await;

            assert_eq!((reads[0].len(), reads[1].len()), (2, 2), "{reads:?}");
            assert_eq!(&reads[0] | &reads[1], paths());
        })
        .await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn a_puller_that_stops_leaves_its_workspaces_to_the_other(pool: PgPool) {
    LocalSet::new()
        .run_until(async {
            a_workspace_each(&pool).await;
            let (first, stopped, of_first) = started(&pool).await;
            let (_second, _, of_second) = started(&pool).await;
            next_reads(&[&of_first, &of_second]).await;

            first.cancel();
            stopped.await.unwrap();

            assert_eq!(next_reads(&[&of_second]).await, [paths()]);
        })
        .await;
}
