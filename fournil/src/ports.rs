//! The scheduler's own ports, served by the publisher, the reviewer and the release circuit,
//! and the runner it drives, which starts nothing while the instance lock is lost.

use std::sync::Arc;

use domain::config::RepositoryConfig;
use domain::event::Cause;
use domain::outcome::Verdict;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::Broker;
use domain::ports::engine::Engine;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, PullRequest, PullRequestId, Releases, Repositories};
use domain::ports::gateway::ModelGateway;
use domain::ports::runner::Runner;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{
    Allotment, Charge, Manifest, MirrorSpec, ReleaseRun, ReleaseSpec, Releaser, RunId, RunSpec,
};
use domain::ticket::{Issue, Milestone, TicketId};
use runner_local::HostRunner;
use runner_local::host::Host;
use scheduler::ports::{Changes, Publication, Update};
use store_postgres::Lease;

#[derive(Debug, thiserror::Error)]
#[error("the instance lock is lost: another instance may hold it")]
struct LockLost;

/// The runner, refusing to start a run while the instance lock is lost: another instance may
/// have taken it, and would start the same run.
#[derive(Debug, Clone)]
pub struct Leased<R> {
    runner: R,
    lease: Lease,
}

impl<R> Leased<R> {
    pub fn new(runner: R, lease: Lease) -> Self {
        Self { runner, lease }
    }

    fn check(&self) -> PortResult<()> {
        if self.lease.is_held() {
            Ok(())
        } else {
            Err(PortError::Transient(Box::new(LockLost)))
        }
    }
}

impl<R: Runner> Runner for Leased<R> {
    async fn start(&self, spec: RunSpec) -> PortResult<()> {
        self.check()?;
        self.runner.start(spec).await
    }

    async fn list_active(&self) -> PortResult<Vec<RunId>> {
        self.runner.list_active().await
    }

    async fn cancel(&self, run: &RunId) -> PortResult<()> {
        self.runner.cancel(run).await
    }

    async fn release(&self, spec: ReleaseSpec) -> PortResult<ReleaseRun> {
        self.check()?;
        self.runner.release(spec).await
    }
}

pub struct Publisher<F, A, E>(pub Arc<publisher::Publisher<F, A, E>>);

impl<F, A, E> scheduler::ports::Publisher for Publisher<F, A, E>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
{
    async fn publish(
        &self,
        issue: &Issue,
        run: &Manifest,
        cause: &Cause,
    ) -> PortResult<Publication> {
        Ok(match self.0.publish(issue, run, cause).await? {
            publisher::Publication::Opened(pull_request) => Publication::Opened(pull_request),
            publisher::Publication::Conflict { files } => Publication::Conflict { files },
        })
    }

    async fn update(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequest,
        cause: &Cause,
    ) -> PortResult<Update> {
        Ok(match self.0.update(ticket, pull_request, cause).await? {
            publisher::Update::UpToDate => Update::UpToDate,
            publisher::Update::Rebased => Update::Rebased,
            publisher::Update::Conflict { files } => Update::Conflict { files },
        })
    }

    async fn changes(&self, ticket: &TicketId) -> PortResult<Changes> {
        let changes = self.0.changes(ticket).await?;
        Ok(Changes {
            files: changes.files,
            lines: changes.lines,
        })
    }

    async fn post_verdict(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        review: &RunId,
        verdict: &Verdict,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0
            .post_verdict(ticket, pull_request, review, verdict, cause)
            .await
    }

    async fn enable_auto_merge(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0.enable_auto_merge(ticket, pull_request, cause).await
    }

    async fn rerun_ci(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0.rerun_ci(ticket, pull_request, cause).await
    }
}

pub struct Reviewer<F, A, E, R>(pub reviewer::Reviewer<F, A, E, R>);

impl<F, A, E, R> scheduler::ports::Reviewer for Reviewer<F, A, E, R>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
    R: Runner,
{
    async fn start(
        &self,
        run: RunId,
        issue: &Issue,
        pull_request: &PullRequest,
        allotment: Allotment,
        charge: Charge,
        mirrors: &[MirrorSpec],
    ) -> PortResult<()> {
        self.0
            .start(run, issue, pull_request, allotment, charge, mirrors)
            .await
    }
}

pub struct ReleaseCircuit<F, A, E, R>(pub publisher::release::ReleaseCircuit<F, A, E, R>);

impl<F, A, E, R> scheduler::ports::ReleaseCircuit for ReleaseCircuit<F, A, E, R>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
    R: Runner + 'static,
{
    async fn advance(
        &self,
        repository: &RepositoryConfig,
        milestones: &[Milestone],
        releaser: Option<Releaser>,
        now: jiff::Timestamp,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0
            .advance(repository, milestones, releaser, now, cause)
            .await
    }
}

/// The runner's mirrors and the publisher's clones, which a purge erases.
pub struct Copies<E, A, B, G, H, F, PA, PE> {
    pub runner: HostRunner<E, A, B, G, H>,
    pub publisher: Arc<publisher::Publisher<F, PA, PE>>,
}

impl<E, A, B, G, H, F, PA, PE> crate::purge::Copies for Copies<E, A, B, G, H, F, PA, PE>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
    G: ModelGateway + 'static,
    H: Host,
    F: ChangeRequests + Repositories + Releases,
    PA: ArtifactStore,
    PE: EventLog,
{
    async fn forget(&self, repo: &RepoRef) -> PortResult<()> {
        self.runner.forget_repository(repo).await?;
        self.publisher.forget_repository(repo).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use domain::budget::Amount;
    use domain::outcome::Role;
    use domain::ports::runner::MockRunner;
    use domain::run::{
        CommitId, GitRemote, Model, ModelAccess, RunInput, RunModel, TargetSpec, TicketText, Usd,
        WorkspaceSpec,
    };
    use domain::secret::Secret;
    use domain::ticket::IssueNumber;
    use sqlx::PgPool;
    use store_postgres::{Database, Heartbeat, InstanceLock};
    use tokio::sync::watch;

    use super::*;

    /// Slow enough that a lost lock reads lost for a while before it is taken again.
    const HEARTBEAT: Heartbeat = Heartbeat {
        every: Duration::from_millis(500),
        timeout: Duration::from_secs(5),
    };

    fn model() -> RunModel {
        RunModel {
            id: Model("claude-opus-5-5".into()),
            access: ModelAccess::AnthropicApiKey(Secret::new("sk-ant-test")),
            prices: Some(domain::run::Prices::flat(5.0, 25.0)),
        }
    }

    fn spec() -> RunSpec {
        let repo = RepoRef::new("github", "acme/shop");
        RunSpec {
            run: RunId("r1".into()),
            ticket: TicketId {
                repo: repo.clone(),
                issue: IssueNumber(7),
            },
            role: Role::Author,
            milestone: None,
            model: model(),
            budget: Amount::Usd(Usd(5.0)),
            charge: Charge {
                workspace: uuid::Uuid::nil(),
                profile: None,
            },
            resume: None,
            workspace: WorkspaceSpec {
                target: TargetSpec {
                    repo,
                    remote: GitRemote {
                        url: "https://github.com/acme/shop.git".into(),
                        username: "x-access-token".into(),
                        token: Secret::new("forge-token"),
                    },
                    base: CommitId("0123abc".into()),
                    checkout: "0123abc".into(),
                },
                mirrors: Vec::new(),
            },
            input: RunInput::Ticket(TicketText {
                title: "Add a file".into(),
                body: "Add f.txt.".into(),
            }),
            broker_project: None,
        }
    }

    fn runner_starting(times: usize) -> MockRunner {
        let mut runner = MockRunner::new();
        runner
            .expect_start()
            .times(times)
            .returning(|_| Box::pin(async { Ok(()) }));
        runner
    }

    /// The lock of `pool`'s database, whose connection was just dropped: its lease reads lost.
    async fn lost_lock(pool: PgPool) -> InstanceLock {
        let lock = Database::migrate(pool.clone())
            .await
            .unwrap()
            .lock_instance(HEARTBEAT)
            .await
            .unwrap();
        sqlx::query(
            "SELECT pg_terminate_backend(pid) FROM pg_locks WHERE locktype = 'advisory' \
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .execute(&pool)
        .await
        .unwrap();
        let lease = lock.lease();
        tokio::time::timeout(Duration::from_secs(10), async {
            while lease.is_held() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the lease never read lost");
        lock
    }

    #[tokio::test]
    async fn starts_a_run_while_the_lock_is_held() {
        let (_held, lease) = watch::channel(true);
        let runner = Leased::new(runner_starting(1), Lease::from(lease));

        let started = runner.start(spec()).await;

        assert!(started.is_ok(), "{started:?}");
    }

    #[tokio::test]
    async fn refuses_a_release_run_while_the_lock_is_lost() {
        let (_held, lease) = watch::channel(false);
        let mut inner = MockRunner::new();
        inner.expect_release().never();
        let runner = Leased::new(inner, Lease::from(lease));
        let spec = ReleaseSpec {
            run: RunId("release".into()),
            target: spec().workspace.target,
            version: "1.2.0".parse().unwrap(),
            model: model(),
            budget: Amount::Usd(Usd(1.0)),
            workspace: uuid::Uuid::nil(),
            pull_requests: Vec::new(),
        };

        let released = runner.release(spec).await;

        assert!(
            matches!(released, Err(PortError::Transient(_))),
            "{released:?}"
        );
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn starts_no_run_once_the_lock_s_connection_drops(pool: PgPool) {
        let lock = lost_lock(pool).await;
        let runner = Leased::new(runner_starting(0), lock.lease());

        let started = runner.start(spec()).await;

        assert!(
            matches!(started, Err(PortError::Transient(_))),
            "{started:?}"
        );
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn starts_runs_again_once_the_lock_is_held_again(pool: PgPool) {
        let lock = lost_lock(pool).await;
        let runner = Leased::new(runner_starting(1), lock.lease());
        tokio::time::timeout(Duration::from_secs(10), lock.lease().held())
            .await
            .expect("the lock was never held again");

        let started = runner.start(spec()).await;

        assert!(started.is_ok(), "{started:?}");
    }
}
