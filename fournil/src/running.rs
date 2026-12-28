//! The runner's own loops: one starts the runs the scheduler asks for, one shows the database that
//! this runner still follows them, and stops those no longer wanted, and one removes what nobody
//! follows any more: the containers of the runners that died, and mirrors.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::convert::Infallible;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::ports::runner::Runner;
use domain::run::{RunId, RunSpec};
use futures_util::FutureExt as _;
use store_postgres::accounts::{StoreError, StoreResult};
use store_postgres::repositories::Repositories;
use store_postgres::runs::{BEAT, HeldRun, HeldRuns, PATIENCE};
use tokio::sync::Notify;
use tokio::task::{self, JoinSet};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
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

/// How long the database has to answer that this runner still holds its runs.
const ANSWER: Duration = Duration::from_secs(5);
/// How long a run goes on without that answer: past it, this runner stops the run, which takes
/// `stop_grace` more, before the scheduler takes it for abandoned and resumes its session elsewhere.
const LET_GO: Duration = PATIENCE.checked_div(2).expect("two is not zero");
/// How often a run held for too long without an answer is looked for, and how soon the database is
/// asked again after it gave none.
const LOOK: Duration = Duration::from_secs(1);

/// How often the containers and the mirrors nobody needs are looked for.
const SWEEP: Duration = Duration::from_mins(1);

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

/// A run this runner follows.
struct Followed {
    /// Cancelled once the scheduler no longer wants it.
    stop: CancellationToken,
    /// Cancelled once this runner may no longer hold it.
    lost: CancellationToken,
    /// When this runner last asked for what the database then said it holds.
    held_at: Instant,
}

/// The runs this runner follows.
#[derive(Default)]
struct Following {
    runs: Mutex<HashMap<RunId, Followed>>,
}

impl Following {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<RunId, Followed>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn runs(&self) -> Vec<RunId> {
        self.lock().keys().cloned().collect()
    }

    /// Notes what the database answered of the runs `asked` about at `at`.
    fn renewed(&self, asked: &[RunId], held: &[HeldRun], at: Instant) {
        let runs = &mut *self.lock();
        for run in asked {
            let Some(followed) = runs.get_mut(run) else {
                continue;
            };
            match held.iter().find(|held| held.run == *run) {
                Some(held) => {
                    if held.renewed {
                        followed.held_at = at;
                    }
                    if !held.wanted {
                        followed.stop.cancel();
                    }
                }
                None => followed.lost.cancel(),
            }
        }
    }

    /// Stops the runs the database has not said this runner holds for [`LET_GO`].
    fn let_go(&self) {
        for followed in self.lock().values() {
            if followed.held_at.elapsed() >= LET_GO {
                followed.lost.cancel();
            }
        }
    }
}

/// Starts on `runner` the runs of `runs`, until `shutdown`, then stops those still going. It erases
/// the mirrors of what `repositories` no longer attaches.
///
/// # Errors
///
/// A queue it cannot listen to.
pub async fn serve<R: Runner + 'static>(
    runs: &HeldRuns,
    repositories: &Repositories,
    runner: R,
    shutdown: &CancellationToken,
) -> Result<(), StoreError> {
    let runner = Arc::new(runner);
    let following = Following::default();
    let woken = Notify::new();
    // Until the last run ended: one that takes its time to stop is still this runner's.
    tokio::select! {
        worked = work(runs, &runner, &following, &woken, shutdown) => worked,
        never = hold(runs, &following, &woken) => match never {},
        never = let_go(&following) => match never {},
        never = sweep(runs, repositories, &*runner) => match never {},
    }
}

async fn work<R: Runner + 'static>(
    runs: &HeldRuns,
    runner: &Arc<R>,
    following: &Following,
    woken: &Notify,
    shutdown: &CancellationToken,
) -> Result<(), StoreError> {
    let mut changed = runs.changed().await?;
    let starts = Arc::new(Starts::default());
    // The workspaces whose runs were claimed, the latest last: they take turns, or one that asks
    // for many runs would start them all before the others.
    let mut served: Vec<Uuid> = Vec::new();
    let mut tasks = JoinSet::new();
    let mut started: HashMap<task::Id, RunId> = HashMap::new();
    while !shutdown.is_cancelled() {
        while !shutdown.is_cancelled()
            && let Some(full) = starts.full()
        {
            let held_at = Instant::now();
            // One that answers too late leaves a run nobody renews, which the scheduler ends.
            let claimed = tokio::select! {
                claimed = answered(runs.claim(&full, &served)) => claimed,
                () = shutdown.cancelled() => break,
            };
            match claimed {
                Ok(Some(spec)) => {
                    let ends = Ends {
                        stop: CancellationToken::new(),
                        lost: CancellationToken::new(),
                        shutdown: shutdown.clone(),
                    };
                    let run = spec.run.clone();
                    let workspace = spec.charge.workspace;
                    served.retain(|id| *id != workspace);
                    served.push(workspace);
                    let followed = Followed {
                        stop: ends.stop.clone(),
                        lost: ends.lost.clone(),
                        held_at,
                    };
                    following.lock().insert(run.clone(), followed);
                    let place = starts.take(workspace);
                    let (runs, runner) = (runs.clone(), Arc::clone(runner));
                    let follow = follow(runs, runner, spec, place, START_WITHIN, ends);
                    started.insert(tasks.spawn(follow).id(), run);
                }
                Ok(None) => break,
                Err(error) => {
                    warn!(error, "cannot read the runs to start");
                    break;
                }
            }
        }
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            Some(ended) = tasks.join_next_with_id() => {
                let id = ended.map_or_else(|error| error.id(), |(id, ())| id);
                if let Some(run) = started.remove(&id) {
                    following.lock().remove(&run);
                }
            }
            () = starts.freed.notified() => {}
            _ = changed.wait() => woken.notify_one(),
        }
    }
    info!("stopping the runs still going");
    runner.shutdown().await;
    while tasks.join_next().await.is_some() {}
    Ok(())
}

/// What the database answers within [`ANSWER`], or why it did not: a connection cut without a word
/// would keep a loop waiting for ever.
async fn answered<T>(question: impl Future<Output = StoreResult<T>>) -> Result<T, String> {
    match tokio::time::timeout(ANSWER, question).await {
        Ok(answer) => answer.map_err(|error| error.to_string()),
        Err(_) => Err("the database takes too long to answer".to_owned()),
    }
}

/// Shows the database that this runner still follows its runs, and stops those it says are no
/// longer wanted, or no longer this runner's.
async fn hold(runs: &HeldRuns, following: &Following, woken: &Notify) -> Infallible {
    loop {
        let mut next = BEAT;
        let asked = following.runs();
        if !asked.is_empty() {
            let at = Instant::now();
            match answered(runs.renew(&asked)).await {
                Ok(held) => {
                    following.renewed(&asked, &held, at);
                    if held.iter().any(|run| !run.renewed) {
                        next = LOOK;
                    }
                }
                Err(error) => {
                    warn!(error, "cannot show that the runs are still followed");
                    next = LOOK;
                }
            }
        }
        tokio::select! {
            () = tokio::time::sleep(next) => {}
            () = woken.notified() => {}
        }
    }
}

/// Stops the runs held for too long without an answer, even while one is waited for.
async fn let_go(following: &Following) -> Infallible {
    loop {
        tokio::time::sleep(LOOK).await;
        following.let_go();
    }
}

async fn sweep(runs: &HeldRuns, repositories: &Repositories, runner: &impl Runner) -> Infallible {
    loop {
        if let Err(error) = discard(runs, runner).await {
            warn!(error, "cannot remove what the runs nobody follows left");
        }
        match answered(repositories.attached()).await {
            Ok(attached) => {
                if let Err(error) = runner.keep_mirrors(&attached).await {
                    warn!(%error, "cannot list the runner's mirrors");
                }
            }
            Err(error) => warn!(error, "cannot read the repositories the workspaces attach"),
        }
        tokio::time::sleep(SWEEP).await;
    }
}

/// Removes the containers and the pods of the runs nobody follows. They are listed first: a run is
/// claimed before its container exists, so that one the database does not hold then is over.
async fn discard(runs: &HeldRuns, runner: &impl Runner) -> Result<(), String> {
    let unfollowed = runner.unfollowed().await.map_err(|e| e.to_string())?;
    if unfollowed.is_empty() {
        return Ok(());
    }
    let live = answered(runs.live(&unfollowed)).await?;
    for run in unfollowed.iter().filter(|run| !live.contains(run)) {
        match runner.discard(run).await {
            Ok(()) => info!(%run, "removed what a run nobody follows left"),
            Err(error) => warn!(%run, %error, "cannot remove what a run nobody follows left"),
        }
    }
    Ok(())
}

/// What ends a run from the outside.
struct Ends {
    stop: CancellationToken,
    lost: CancellationToken,
    shutdown: CancellationToken,
}

/// Starts the run of `spec` and follows it to its end, or until one of `ends`. `place` is held
/// until its engine runs, and a start that lasts longer than `within` is stopped.
async fn follow<R: Runner>(
    runs: HeldRuns,
    runner: Arc<R>,
    spec: RunSpec,
    place: Place,
    within: Duration,
    ends: Ends,
) {
    let run = &spec.run.clone();
    let runs = &runs;
    let shutdown = &ends.shutdown;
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
        record(run, shutdown, || runs.started(run)).await;
        runner.ended(run).await;
        None
    };
    tokio::pin!(followed);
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
            () = ends.stop.cancelled() => Unwanted::Stopped,
            () = ends.lost.cancelled() => Unwanted::Lost,
            () = overdue => Unwanted::Late,
        }
    };
    let failure = tokio::select! {
        // The start first: a cancel finds nothing to stop before it is under way.
        biased;
        failure = &mut followed => failure,
        why = unwanted => {
            let stopping = async {
                if matches!(why, Unwanted::Lost) {
                    warn!(%run, "this runner may no longer hold the run, stopping it");
                    runner.interrupt(run).await;
                } else if let Err(error) = runner.cancel(run).await {
                    warn!(%run, %error, "cannot stop the run");
                }
            };
            let ((), failure) = tokio::join!(stopping, followed);
            match why {
                Unwanted::Late => failure.map(|_| "it took too long to start".to_owned()),
                Unwanted::Stopped | Unwanted::Lost => failure,
            }
        }
    };
    if let Some(failure) = &failure {
        warn!(%run, failure, "the run did not start");
    }
    record(run, shutdown, || runs.ended(run, failure.as_deref())).await;
}

/// Why a run is stopped before it ends.
enum Unwanted {
    Stopped,
    Lost,
    Late,
}

/// Tells the database how `run` stands, until it takes it: a run it holds as going keeps its
/// ticket waiting. Tried once when the runner stops: the scheduler ends the run once nobody
/// follows it.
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
