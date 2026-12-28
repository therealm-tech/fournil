//! The runner's own loop: it starts the runs the scheduler asks for, stops those it no longer
//! wants, and records how each stands.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::ports::runner::Runner;
use domain::run::{RunId, RunSpec};
use futures_util::FutureExt as _;
use store_postgres::accounts::{StoreError, StoreResult};
use store_postgres::credentials::OpeningKey;
use store_postgres::runs::Runs;
use tokio::sync::Notify;
use tokio::task::{self, JoinSet};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// How many runs start at once: each fetches its repositories, then waits for its container or
/// its pod.
const STARTS_AT_ONCE: usize = 4;
/// How many of them may be of one workspace: its repositories may be slow to fetch, or never end.
const STARTS_PER_WORKSPACE: usize = 2;
/// How long a run may take to start, before it gives its place to another.
const START_WITHIN: Duration = Duration::from_mins(10);

/// How long to wait before telling the database again how a run stands.
const RETRY: Duration = Duration::from_secs(5);

/// The workspaces of the runs that start, one entry for each run.
#[derive(Default)]
struct Starts {
    workspaces: Mutex<Vec<Uuid>>,
    freed: Notify,
}

/// The place of a run that starts, given back when dropped.
struct Place {
    starts: Arc<Starts>,
    workspace: Uuid,
}

impl Starts {
    /// The workspaces that may start no other run now, `None` when no run may start.
    fn full(&self) -> Option<Vec<Uuid>> {
        let starting = self
            .workspaces
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let count = |id: &Uuid| starting.iter().filter(|other| *other == id).count();
        (starting.len() < STARTS_AT_ONCE).then(|| {
            let full = starting
                .iter()
                .filter(|id| count(id) >= STARTS_PER_WORKSPACE);
            full.copied().collect()
        })
    }

    fn take(self: &Arc<Self>, workspace: Uuid) -> Place {
        let mut starting = self
            .workspaces
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        starting.push(workspace);
        Place {
            starts: Arc::clone(self),
            workspace,
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let starts = &self.starts;
        let mut starting = starts
            .workspaces
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = starting.iter().position(|id| *id == self.workspace) {
            starting.swap_remove(at);
        }
        starts.freed.notify_one();
    }
}

/// Starts on `runner` the runs of `runs` sealed to `key`, until `shutdown`, then stops those still
/// going.
///
/// # Errors
///
/// A queue it cannot listen to.
pub async fn serve<R: Runner + 'static>(
    runs: &Runs,
    key: &OpeningKey,
    runner: R,
    shutdown: &CancellationToken,
) -> Result<(), StoreError> {
    let runner = Arc::new(runner);
    let mut changed = runs.changed().await?;
    let starts = Arc::new(Starts::default());
    // The workspaces whose runs were claimed, the latest last: they take turns, or one that asks
    // for many runs would start them all before the others.
    let mut served: Vec<Uuid> = Vec::new();
    let mut tasks = JoinSet::new();
    let mut going: HashMap<task::Id, (RunId, CancellationToken)> = HashMap::new();
    while !shutdown.is_cancelled() {
        let followed: Vec<_> = going.values().map(|(run, _)| run.clone()).collect();
        if let Err(error) = runs.end_lost(key, &followed).await {
            warn!(%error, "cannot end the runs claimed and never followed");
        }
        if let Err(error) = stop_unwanted(runs, &going).await {
            warn!(%error, "cannot read which runs are to stop");
        }
        while !shutdown.is_cancelled()
            && let Some(full) = starts.full()
        {
            match runs.claim(key, &full, &served).await {
                Ok(Some(spec)) => {
                    let stop = CancellationToken::new();
                    let run = spec.run.clone();
                    let workspace = spec.charge.workspace;
                    served.retain(|id| *id != workspace);
                    served.push(workspace);
                    let place = starts.take(workspace);
                    let follow = follow(
                        runs.clone(),
                        Arc::clone(&runner),
                        spec,
                        place,
                        START_WITHIN,
                        stop.clone(),
                        shutdown.clone(),
                    );
                    going.insert(tasks.spawn(follow).id(), (run, stop));
                }
                Ok(None) => break,
                Err(error) => {
                    warn!(%error, "cannot read the runs to start");
                    break;
                }
            }
        }
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            Some(ended) = tasks.join_next_with_id() => {
                let id = ended.map_or_else(|error| error.id(), |(id, ())| id);
                going.remove(&id);
            }
            () = starts.freed.notified() => {}
            _ = changed.wait() => {}
        }
    }
    info!("stopping the runs still going");
    runner.shutdown().await;
    while tasks.join_next().await.is_some() {}
    Ok(())
}

async fn stop_unwanted(
    runs: &Runs,
    going: &HashMap<task::Id, (RunId, CancellationToken)>,
) -> StoreResult<()> {
    let ids: Vec<_> = going
        .values()
        .filter(|(_, stop)| !stop.is_cancelled())
        .map(|(run, _)| run.clone())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let wanted = runs.wanted(&ids).await?;
    for (run, stop) in going.values() {
        if ids.contains(run) && !wanted.contains(run) {
            debug!(%run, "the run is no longer wanted, stopping it");
            stop.cancel();
        }
    }
    Ok(())
}

/// Starts the run of `spec` and follows it to its end, or to `stop`. `place` is held until its
/// engine runs, and a start that lasts longer than `within` is stopped.
async fn follow<R: Runner>(
    runs: Runs,
    runner: Arc<R>,
    spec: RunSpec,
    place: Place,
    within: Duration,
    stop: CancellationToken,
    shutdown: CancellationToken,
) {
    let run = &spec.run.clone();
    let runs = &runs;
    let started = CancellationToken::new();
    let followed = async {
        // A panic would leave the run going for ever, and its ticket with it.
        match AssertUnwindSafe(runner.start(spec)).catch_unwind().await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Some(error.to_string()),
            Err(_) => return Some("its start panicked".to_owned()),
        }
        started.cancel();
        drop(place);
        record(run, &shutdown, || runs.started(run)).await;
        runner.ended(run).await;
        None
    };
    tokio::pin!(followed);
    let mut late = false;
    let overdue = async {
        if tokio::time::timeout(within, started.cancelled())
            .await
            .is_ok()
        {
            std::future::pending::<()>().await;
        }
    };
    let unwanted = async {
        tokio::select! {
            () = stop.cancelled() => {}
            () = overdue => late = true,
        }
    };
    let failure = tokio::select! {
        // The start first: a cancel finds nothing to stop before it is under way.
        biased;
        failure = &mut followed => failure,
        () = unwanted => {
            let (cancelled, failure) = tokio::join!(runner.cancel(run), followed);
            if let Err(error) = cancelled {
                warn!(%run, %error, "cannot stop the run");
            }
            failure
        }
    };
    let failure = if late {
        failure.map(|_| "it took too long to start".to_owned())
    } else {
        failure
    };
    if let Some(failure) = &failure {
        warn!(%run, failure, "the run did not start");
    }
    record(run, &shutdown, || runs.ended(run, failure.as_deref())).await;
}

/// Tells the database how `run` stands, until it takes it: a run it holds as going keeps its
/// ticket waiting. Tried once when fournil stops, the next one giving up every run it finds.
async fn record<F: Future<Output = StoreResult<()>>>(
    run: &RunId,
    shutdown: &CancellationToken,
    tell: impl Fn() -> F,
) {
    while let Err(error) = tell().await {
        warn!(%run, %error, "cannot record how the run stands");
        if shutdown.is_cancelled() {
            return;
        }
        tokio::select! {
            () = shutdown.cancelled() => {}
            () = tokio::time::sleep(RETRY) => {}
        }
    }
}
