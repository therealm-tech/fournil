//! The scheduler's own loop: once it holds the instance lock, it decides each ticket's next step
//! from what the pullers kept, and asks for it in the database. The purger and the notifier run
//! beside it.

#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use broker::RunAccesses;
use domain::config::{Component, OperatorConfig};
use domain::observation::Snapshot;
use engine_pi::{BinaryError, CatalogueError, Pi};
use gateway::RunLeases;
use notifier_webhook::ChatPoster;
use scheduler::{Ports, Scheduler};
use store_postgres::accounts::StoreError;
use store_postgres::credentials::{KeyError, Keyring, OpeningKey};
use store_postgres::event_log::PgEventLog;
use store_postgres::runs::SealedRuns;
use store_postgres::{Database, DatabaseError, Heartbeat, InstanceLock, Lease, LockError};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::connections::ConnectionWatch;
use crate::feed::{Feed, SETTLE, schedule};
use crate::forges::{Forges, Refusals, keyring};
use crate::listing::{LOOK_EVERY, Listing};
use crate::notifications::Notifications;
use crate::notifier::WorkspaceNotifier;
use crate::purge::Purger;
use crate::run_keys::{RunKeyError, RunnersApart};
use crate::ticking::reconcile;
use crate::{ports, workspaces};

#[derive(Debug, thiserror::Error)]
pub enum SchedulingError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    CredentialKey(#[from] KeyError),
    #[error(transparent)]
    RunKey(#[from] RunKeyError),
    #[error(transparent)]
    Binary(#[from] BinaryError),
    #[error("cannot read the models pi reaches")]
    Prices(#[from] CatalogueError),
    #[error("cannot build the client that checks forge credentials")]
    ConnectionCheck(#[source] reqwest::Error),
    #[error("cannot build the client that posts to the webhooks")]
    Chat(#[source] reqwest::Error),
    #[error("cannot follow the event log")]
    EventLog(#[source] StoreError),
    #[error("cannot listen to what the pullers keep")]
    Snapshots(#[source] StoreError),
}

/// The turn of this instance to schedule: the instance lock, and what the pullers read since. Taken
/// before a puller of this process starts its first pass, which the feed would leave out otherwise.
pub struct Turn {
    pub lock: InstanceLock,
    pub feed: Feed,
}

impl Turn {
    /// `None` while another instance has its turn.
    ///
    /// # Errors
    ///
    /// A database that cannot be asked for the lock.
    pub async fn now(database: &Database) -> Result<Option<Self>, LockError> {
        let locked = database.try_lock_instance(Heartbeat::default()).await?;
        match locked {
            Some(lock) => Ok(Some(Self::starting(database, lock).await)),
            None => Ok(None),
        }
    }

    /// The turn after the instance that has it, or `None` when `shutdown` is cancelled first.
    pub async fn next(database: &Database, shutdown: &CancellationToken) -> Option<Self> {
        let lock = database
            .wait_for_instance_lock(Heartbeat::default(), shutdown)
            .await?;
        // That instance may have just moved a ticket, which its forge does not show at once.
        tokio::time::sleep(SETTLE).await;
        Some(Self::starting(database, lock).await)
    }

    async fn starting(database: &Database, lock: InstanceLock) -> Self {
        let feed = Feed::start(database.snapshots(), lock.lease()).await;
        Self { lock, feed }
    }
}

/// `fournil scheduler`: the scheduler alone, until `shutdown`.
///
/// # Errors
///
/// A database it cannot reach, a key it cannot read, or a pi binary
/// that is not found, does not start or cannot list its models.
pub async fn scheduler(
    config: &OperatorConfig,
    shutdown: CancellationToken,
) -> Result<(), SchedulingError> {
    let scheduling = Scheduling::read(config, keyring(&config.model_providers)?)?;
    let runners = RunnersApart::read(config)?;
    let database = Database::connect(&config.database, Component::Scheduler).await?;
    let turn = Turn::now(&database).await?;
    Box::pin(scheduling.lead(config, &database, turn, runners, &shutdown)).await
}

/// What the scheduler asks its runs with.
pub struct Hands {
    pub asked: SealedRuns,
    pub leases: RunLeases,
    pub accesses: RunAccesses,
    /// Whether there are runners to ask, in this process or apart.
    pub runners: bool,
}

impl Hands {
    /// Those of a scheduler with no runner in its process, which asks the `runners` apart, if any.
    fn apart(database: &Database, runners: Option<RunnersApart>) -> Self {
        let some = runners.is_some();
        let RunnersApart {
            runners,
            gateway,
            gateway_url,
            broker_url,
        } = runners.unwrap_or_else(|| {
            // Keys nothing opens: it asks for no run, and only ends those left.
            let nobody = || OpeningKey::generate().sealing_key().clone();
            RunnersApart {
                runners: nobody(),
                gateway: nobody(),
                gateway_url: String::new(),
                broker_url: String::new(),
            }
        });
        Self {
            asked: database.runs().sealed_to(runners),
            leases: RunLeases::new(&database.leases(), gateway, &gateway_url),
            accesses: RunAccesses::new(database.broker(), broker_url),
            runners: some,
        }
    }
}

/// What the scheduler reads outside the database, before it waits for its turn.
pub struct Scheduling {
    /// The engine as fournil's host runs it, which says which models have a price.
    engine: Pi,
    keyring: Option<Keyring>,
    connection_check: ui::HttpConnectionCheck,
    chat: ChatPoster,
    refusals: Refusals,
}

impl Scheduling {
    /// # Errors
    ///
    /// A pi binary that is not found, does not start or cannot list its models.
    pub fn read(
        config: &OperatorConfig,
        keyring: Option<Keyring>,
    ) -> Result<Self, SchedulingError> {
        Ok(Self {
            engine: Pi::start(&config.runner.local.pi.program)?
                .with_prices(&pricing_env(config))?,
            keyring,
            connection_check: ui::HttpConnectionCheck::new()
                .map_err(SchedulingError::ConnectionCheck)?,
            chat: ChatPoster::new().map_err(SchedulingError::Chat)?,
            refusals: Refusals::default(),
        })
    }

    /// Where the roles beside it note the connections a forge refuses, for it to check.
    pub fn refusals(&self) -> Refusals {
        self.refusals.clone()
    }

    pub fn engine(&self) -> &Pi {
        &self.engine
    }

    /// Schedules until `shutdown`, asking for the runs of the `runners` apart, once it is the turn of
    /// this instance when it has no `turn`.
    ///
    /// # Errors
    ///
    /// A database that cannot be listened to.
    pub async fn lead(
        self,
        config: &OperatorConfig,
        database: &Database,
        turn: Option<Turn>,
        runners: Option<RunnersApart>,
        shutdown: &CancellationToken,
    ) -> Result<(), SchedulingError> {
        let turn = match turn {
            Some(turn) => turn,
            None => match Turn::next(database, shutdown).await {
                Some(turn) => turn,
                None => return Ok(()),
            },
        };
        let Turn { lock, feed } = turn;
        let hands = Hands::apart(database, runners);
        let scheduled = Box::pin(self.serve(config, database, &lock, feed, hands, shutdown)).await;
        lock.release().await;
        scheduled
    }

    /// Reconciles while `lock` is held, until `shutdown`. Before each tick, it purges what deleted
    /// workspaces left, and replaces the forge connections that no longer serve. It checks them and lists
    /// their repositories beside.
    ///
    /// # Errors
    ///
    /// A database that cannot be listened to.
    pub async fn serve(
        self,
        config: &OperatorConfig,
        database: &Database,
        lock: &InstanceLock,
        mut feed: Feed,
        hands: Hands,
        shutdown: &CancellationToken,
    ) -> Result<(), SchedulingError> {
        let Hands {
            asked,
            leases,
            accesses,
            runners,
        } = hands;
        let events = database.event_log();
        let notifier = WorkspaceNotifier::new(
            database.clone(),
            self.keyring.clone(),
            config.webhook_hosts.clone(),
            self.chat,
        );
        let notifications = Notifications::new(events.clone(), notifier.clone())
            .await
            .map_err(SchedulingError::EventLog)?;
        let (listing, watch) = connection_loops(
            config,
            database,
            self.keyring.as_ref(),
            self.connection_check,
            &self.refusals,
        );
        let forges = Forges::new(
            database.clone(),
            self.keyring.clone(),
            config.allowed_hosts.clone(),
            self.refusals,
        );
        let guarded = ports::Leased::new(asked.clone(), lock.lease());
        let ports = Ports {
            forge: ports::Leased::new(forges.clone(), lock.lease()),
            runs: guarded.clone(),
            artifacts: database.artifacts(),
            events,
            publisher: ports::Leased::new(database.commands(), lock.lease()),
            workspaces: workspaces::Workspaces::new(
                database.clone(),
                forges,
                self.keyring,
                self.engine,
            ),
            stuck_alerts: ports::StuckAlerts(database.stuck_alerts()),
            leases: ports::Leased::new(leases, lock.lease()),
            broker: ports::Leased::new(accesses, lock.lease()),
        };
        let mut scheduler = Scheduler::new(ports, config.clone());
        if !runners {
            warn!(
                "no runner in this process, and no `runner.public_key_file` for those apart: no run starts, and the tickets that need one wait"
            );
            scheduler = scheduler.without_runner();
        }
        let purger = Purger::new(database.purges(), guarded, database.artifacts());
        let mut wakeups = database
            .snapshots()
            .wakeups()
            .await
            .map_err(SchedulingError::Snapshots)?;
        let interval = config.timing.poll_interval;
        info!(poll_interval = ?interval, "scheduling");
        let switched = AtomicBool::new(false);
        let ticks = schedule(
            &mut feed,
            &mut wakeups,
            interval,
            shutdown,
            lock.lease(),
            async || {
                time_out(&asked, config.quotas.run_duration).await;
                end_abandoned(&asked).await;
                purger.purge(jiff::Timestamp::now()).await;
                watch.watch(jiff::Timestamp::now()).await;
                switched.store(true, Ordering::Relaxed);
            },
            async |snapshot: &Snapshot| {
                if switched.swap(false, Ordering::Relaxed) {
                    scheduler.switched();
                }
                scheduler.tick(snapshot).await;
            },
        );
        // In a task of its own, so that a slow webhook holds back no tick; stopped after the last.
        let stop = CancellationToken::new();
        let notifying = tokio::spawn(notifications.run(stop.clone()));
        tokio::join!(
            ticks,
            keep_asking(&listing, &watch, shutdown, [lock.lease(), lock.lease()])
        );
        stop.cancel();
        if let Err(error) = notifying.await {
            warn!(%error, "the notifier's task failed");
        }
        notifier.finish().await;
        Ok(())
    }
}

/// Stops the runs past the longest their quota lets them last, `default` without an exception.
async fn time_out(asked: &SealedRuns, default: Duration) {
    match asked.time_out(default).await {
        Ok(stopped) => {
            for run in stopped {
                info!(%run, "the run went past the longest it may last, stopping it");
            }
        }
        Err(error) => warn!(%error, "cannot stop the runs past their time"),
    }
}

/// Ends the runs whose runner died, whose sessions the scheduler then resumes.
async fn end_abandoned(asked: &SealedRuns) {
    if let Err(error) = asked.end_abandoned().await {
        warn!(%error, "cannot end the runs no runner follows");
    }
    match asked.overdue().await {
        Ok(0) => {}
        Ok(runs) => warn!(
            runs,
            "no runner has claimed these runs for five minutes: is one up, with the private key of `runner.public_key_file`, and free to start them?"
        ),
        Err(error) => warn!(%error, "cannot count the runs that wait for a runner"),
    }
}

/// What asks the forges about the connections themselves: the repositories each reaches, and whether
/// its credential still works.
fn connection_loops(
    config: &OperatorConfig,
    database: &Database,
    keyring: Option<&Keyring>,
    check: ui::HttpConnectionCheck,
    refusals: &Refusals,
) -> (
    Listing<ui::HttpConnectionCheck>,
    ConnectionWatch<ui::HttpConnectionCheck, PgEventLog>,
) {
    let listing = Listing::new(
        database.clone(),
        keyring.cloned(),
        config.allowed_hosts.clone(),
        check.clone(),
    );
    let watch = ConnectionWatch::new(
        database.connections(),
        keyring.cloned(),
        config.allowed_hosts.clone(),
        check,
        database.event_log(),
        refusals.clone(),
    );
    (listing, watch)
}

/// Asks the forges what the connections reach and whether they still serve, beside the ticks: a slow
/// forge delays none.
async fn keep_asking(
    listing: &Listing<ui::HttpConnectionCheck>,
    watch: &ConnectionWatch<ui::HttpConnectionCheck, PgEventLog>,
    shutdown: &CancellationToken,
    [lists, checks]: [Lease; 2],
) {
    tokio::join!(
        keep(async || listing.pass().await, shutdown, lists),
        keep(
            async || watch.check(jiff::Timestamp::now()).await,
            shutdown,
            checks
        ),
    );
}

/// Does `pass` every [`LOOK_EVERY`], until `shutdown` is cancelled.
async fn keep(pass: impl AsyncFn(), shutdown: &CancellationToken, mut lease: Lease) {
    reconcile(
        shutdown,
        async || lease.held().await,
        async || {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => {}
                () = pass() => {}
            }
        },
        async || tokio::time::sleep(LOOK_EVERY).await,
    )
    .await;
}

/// What pi gets to list the prices of its Anthropic models: where to find node, and a
/// placeholder key, which reaches the whole catalogue as `PI_OFFLINE` keeps pi from calling
/// anything.
pub fn pricing_env(config: &OperatorConfig) -> Vec<(String, String)> {
    let mut env = vec![("PATH".to_owned(), std::env::var("PATH").unwrap_or_default())];
    env.extend(config.runner.env.clone());
    env.push(("ANTHROPIC_API_KEY".to_owned(), "placeholder".to_owned()));
    env
}
