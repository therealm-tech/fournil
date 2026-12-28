//! The scheduler's own ports, served by the publisher, the reviewer and the database, the runner
//! it drives, which starts nothing while the instance lock is lost, and the puller's observations.

use std::sync::Arc;

use domain::event::Cause;
use domain::observation::{Snapshot, TicketRecord};
use domain::outcome::Verdict;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::Broker;
use domain::ports::engine::Engine;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, PullRequest, PullRequestId, Repositories};
use domain::ports::gateway::{GatewayAccess, Metered, ModelGateway, ModelLeases, Opening};
use domain::ports::runner::Runner;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{Allotment, Charge, CommitId, Manifest, MirrorSpec, RunId, RunSpec};
use domain::ticket::{Issue, TicketId};
use runner_local::HostRunner;
use runner_local::host::Host;
use scheduler::ports::{Changes, Publication, Update};
use store_postgres::Lease;
use store_postgres::accounts::StoreError;
use store_postgres::snapshots::Snapshots;

#[derive(Debug, thiserror::Error)]
#[error("the instance lock is lost: another instance may hold it")]
struct LockLost;

/// The runner, refusing to start a run while the instance lock is lost: another instance may
/// have taken it, and would start the same run. The runs' leases too, whose close would then cut
/// the runs of that instance.
#[derive(Debug, Clone)]
pub struct Leased<R> {
    guarded: R,
    lease: Lease,
}

impl<R> Leased<R> {
    pub fn new(guarded: R, lease: Lease) -> Self {
        Self { guarded, lease }
    }

    fn check(&self) -> PortResult<()> {
        if self.lease.is_held() {
            Ok(())
        } else {
            Err(PortError::Transient(Box::new(LockLost)))
        }
    }
}

impl<L: ModelLeases> ModelLeases for Leased<L> {
    async fn open(&self, opening: &Opening) -> PortResult<GatewayAccess> {
        self.check()?;
        self.guarded.open(opening).await
    }

    async fn settle_all_but(&self, active: &[RunId]) -> PortResult<Vec<(RunId, Option<Metered>)>> {
        self.check()?;
        self.guarded.settle_all_but(active).await
    }

    async fn forget(&self, run: &RunId) -> PortResult<()> {
        self.guarded.forget(run).await
    }
}

/// The puller's observations, kept in the database: a snapshot for the scheduler, and a record
/// of each ticket for the web UI.
pub struct Observations {
    pub records: store_postgres::observations::Observations,
    pub snapshots: Snapshots,
}

impl puller::Observations for Observations {
    async fn now(&self) -> PortResult<jiff::Timestamp> {
        self.snapshots.now().await.map_err(unavailable)
    }

    async fn publish(&self, snapshot: &Snapshot) -> PortResult<Vec<RepoRef>> {
        self.snapshots.keep(snapshot).await.map_err(unavailable)
    }

    async fn known(&self, tracked: &[TicketId]) -> PortResult<Vec<TicketRecord>> {
        self.records.known(tracked).await.map_err(unavailable)
    }

    async fn record(
        &self,
        at: jiff::Timestamp,
        records: &[TicketRecord],
        gone: &[TicketId],
    ) -> PortResult<()> {
        self.records
            .record(at, records, gone)
            .await
            .map_err(unavailable)
    }
}

fn unavailable(error: StoreError) -> PortError {
    PortError::Transient(Box::new(error))
}

impl<R: Runner> Runner for Leased<R> {
    async fn start(&self, spec: RunSpec) -> PortResult<()> {
        self.check()?;
        self.guarded.start(spec).await
    }

    async fn list_active(&self) -> PortResult<Vec<RunId>> {
        self.guarded.list_active().await
    }

    async fn cancel(&self, run: &RunId) -> PortResult<()> {
        self.guarded.cancel(run).await
    }
}

pub struct Publisher<F, A, E>(pub Arc<publisher::Publisher<F, A, E>>);

impl<F, A, E> scheduler::ports::Publisher for Publisher<F, A, E>
where
    F: ChangeRequests + Repositories,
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
            publisher::Update::UpToDate { head } => Update::UpToDate { head },
            publisher::Update::Rebased => Update::Rebased,
            publisher::Update::Conflict { files } => Update::Conflict { files },
        })
    }

    async fn changes(&self, ticket: &TicketId) -> PortResult<Changes> {
        let changes = self.0.changes(ticket).await?;
        Ok(Changes {
            head: changes.head,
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
        head: &CommitId,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0
            .enable_auto_merge(ticket, pull_request, head, cause)
            .await
    }

    async fn disable_auto_merge(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0.disable_auto_merge(ticket, pull_request, cause).await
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
    F: ChangeRequests + Repositories,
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
    F: ChangeRequests + Repositories,
    PA: ArtifactStore,
    PE: EventLog,
{
    async fn forget(&self, repo: &RepoRef) -> PortResult<()> {
        self.runner.forget_repository(repo).await?;
        self.publisher.forget_repository(repo).await
    }
}

/// The alerts of stuck tickets, in the database.
pub struct StuckAlerts(pub store_postgres::stuck_alerts::StuckAlerts);

impl scheduler::ports::StuckAlerts for StuckAlerts {
    async fn last(&self, ticket: &TicketId) -> PortResult<Option<jiff::Timestamp>> {
        self.0.last(ticket).await.map_err(unavailable)
    }

    async fn record(&self, ticket: &TicketId, blocked_since: jiff::Timestamp) -> PortResult<()> {
        self.0
            .record(ticket, blocked_since)
            .await
            .map_err(unavailable)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use domain::outcome::Role;
    use domain::ports::gateway::GatewayAccess;
    use domain::ports::runner::MockRunner;
    use domain::run::{
        CommitId, GitRemote, LeasedModel, Model, ModelApi, RunInput, TargetSpec, TicketText, Usd,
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

    fn model() -> LeasedModel {
        LeasedModel {
            id: Model("claude-opus-5-5".into()),
            api: ModelApi::Anthropic,
            prices: Some(domain::run::Prices::flat(5.0, 25.0)),
            gateway: GatewayAccess {
                base_url: "http://127.0.0.1:4100/models/anthropic".into(),
                token: Secret::new("fournil-run-token"),
            },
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
            model: model(),
            budget: Some(Usd(5.0)),
            charge: Charge {
                workspace: uuid::Uuid::nil(),
                profile: None,
                budget: None,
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
        let lock = Database::from_pool(pool.clone())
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
