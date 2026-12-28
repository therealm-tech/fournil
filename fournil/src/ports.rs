//! The scheduler's own ports, served by the publisher's queue, the runs and the database, where it
//! asks for nothing while the instance lock is lost, and the puller's observations.

use domain::command::{Answer, Command};
use domain::event::{Cause, RunStarted};
use domain::observation::{Snapshot, TicketRecord};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::Broker;
use domain::ports::engine::Engine;
use domain::ports::gateway::{GatewayAccess, Metered, ModelGateway, ModelLeases, Opening};
use domain::ports::runner::{FiledRun, Runs};
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{RunId, RunSpec};
use domain::ticket::TicketId;
use runner_local::HostRunner;
use runner_local::host::Host;
use store_postgres::Lease;
use store_postgres::accounts::StoreError;
use store_postgres::commands::Commands;
use store_postgres::snapshots::Snapshots;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
#[error("the instance lock is lost: another instance may hold it")]
struct LockLost;

/// The runs, asking for none while the instance lock is lost: another instance may have taken it,
/// and would start the same run. The runs' leases too, whose close would then cut the runs of that
/// instance, and the publisher's queue, where it would withdraw what that instance filed.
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

    async fn publish(&self, snapshot: &Snapshot) -> PortResult<()> {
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

impl<R: Runs> Runs for Leased<R> {
    async fn start(
        &self,
        spec: &RunSpec,
        announcement: &RunStarted,
        cause: &Cause,
    ) -> PortResult<()> {
        self.check()?;
        self.guarded.start(spec, announcement, cause).await
    }

    async fn cancel(&self, run: &RunId) -> PortResult<()> {
        self.check()?;
        self.guarded.cancel(run).await
    }

    async fn list(&self) -> PortResult<Vec<FiledRun>> {
        self.guarded.list().await
    }

    async fn announced(&self, run: &RunId) -> PortResult<()> {
        self.check()?;
        self.guarded.announced(run).await
    }

    async fn forget(&self, run: &RunId) -> PortResult<()> {
        self.check()?;
        self.guarded.forget(run).await
    }
}

impl scheduler::ports::Publisher for Leased<Commands> {
    async fn ask(
        &self,
        workspace: Uuid,
        ticket: &TicketId,
        command: &Command,
        cause: &Cause,
        urgent: bool,
    ) -> PortResult<Answer> {
        self.check()?;
        self.guarded
            .ask(workspace, ticket, command, cause, urgent)
            .await
    }

    async fn settle(&self, ticket: &TicketId, keep: &[Command]) -> PortResult<()> {
        self.check()?;
        self.guarded.settle(ticket, keep).await
    }

    async fn tickets(&self) -> PortResult<Vec<(Uuid, TicketId)>> {
        self.guarded.tickets().await
    }
}

impl<E, A, B, G, H> crate::purge::Copies for HostRunner<E, A, B, G, H>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
    G: ModelGateway + 'static,
    H: Host,
{
    async fn forget(&self, workspace: Uuid, repo: &RepoRef) -> PortResult<()> {
        self.forget_repository(workspace, repo).await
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

    use domain::ports::runner::MockRuns;
    use domain::run::CommitId;
    use sqlx::PgPool;
    use store_postgres::testing::{announcement, run_spec};
    use store_postgres::{Database, Heartbeat, InstanceLock};
    use tokio::sync::watch;

    use super::*;

    /// Slow enough that a lost lock reads lost for a while before it is taken again.
    const HEARTBEAT: Heartbeat = Heartbeat {
        every: Duration::from_millis(500),
        timeout: Duration::from_secs(5),
    };

    async fn start(runs: &impl Runs) -> PortResult<()> {
        let spec = run_spec("r1", 7);
        let started = announcement(&spec);
        runs.start(&spec, &started, &Cause::start()).await
    }

    fn runner_starting(times: usize) -> MockRuns {
        let mut runner = MockRuns::new();
        runner
            .expect_start()
            .times(times)
            .returning(|_, _, _| Box::pin(async { Ok(()) }));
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

        let started = start(&runner).await;

        assert!(started.is_ok(), "{started:?}");
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn starts_no_run_once_the_lock_s_connection_drops(pool: PgPool) {
        let lock = lost_lock(pool).await;
        let runner = Leased::new(runner_starting(0), lock.lease());

        let started = start(&runner).await;

        assert!(
            matches!(started, Err(PortError::Transient(_))),
            "{started:?}"
        );
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn asks_nothing_of_the_publisher_once_the_lock_s_connection_drops(pool: PgPool) {
        let lock = lost_lock(pool.clone()).await;
        let commands = Commands::new(pool);
        let guarded = Leased::new(commands.clone(), lock.lease());
        let command = Command::Changes {
            head: CommitId("0123abc".into()),
        };
        let ticket = run_spec("r1", 7).ticket;

        let asked = scheduler::ports::Publisher::ask(
            &guarded,
            Uuid::nil(),
            &ticket,
            &command,
            &Cause::start(),
            true,
        )
        .await;

        assert!(matches!(asked, Err(PortError::Transient(_))), "{asked:?}");
        assert_eq!(commands.tickets().await.unwrap(), []);
    }

    #[sqlx::test(migrator = "store_postgres::MIGRATOR")]
    async fn starts_runs_again_once_the_lock_is_held_again(pool: PgPool) {
        let lock = lost_lock(pool).await;
        let runner = Leased::new(runner_starting(1), lock.lease());
        tokio::time::timeout(Duration::from_secs(10), lock.lease().held())
            .await
            .expect("the lock was never held again");

        let started = start(&runner).await;

        assert!(started.is_ok(), "{started:?}");
    }
}
