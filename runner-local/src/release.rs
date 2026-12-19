//! A release run: the engine as the releaser, in a workspace on the default branch prepared
//! like an author's, run to its end.

use std::path::Path;
use std::time::Duration;

use domain::budget::{Amount, Usage};
use domain::outcome::{Outcome, ReleaserOutcome, Role};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::Broker;
use domain::ports::engine::{Engine, EngineEvent, StopReason, StreamReader};
use domain::ports::gateway::ModelGateway;
use domain::ports::{PortError, PortResult};
use domain::release::Release;
use domain::run::{Bundle, ReleaseManifest, ReleaseRun, ReleaseSpec, RunEnd, RunId};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::host::{BundleError, Host, Layout, Place, Process};
use crate::{Inner, Output, RunError, charged, remove_dir, write_files};

/// Why a releaser crashed, as its run's end gives it.
#[derive(Debug, thiserror::Error)]
enum ReleaseError {
    #[error("the releaser ran past its timeout")]
    Timeout,
    #[error("the releaser stopped with no outcome: {0}")]
    Crashed(String),
    #[error("the releaser committed nothing")]
    NothingCommitted,
    #[error("the releaser's commit is not on top of the base commit")]
    NotOnBase,
    #[error("cannot bundle the release commit: {0}")]
    Bundle(String),
}

/// A release run the runner stopped is worth starting again, unlike a failed one.
fn stopped() -> PortError {
    PortError::Transient(Box::new(RunError::Cancelled))
}

impl From<BundleError> for ReleaseError {
    fn from(error: BundleError) -> Self {
        match error {
            BundleError::NothingCommitted => Self::NothingCommitted,
            BundleError::NotOnBase(_) => Self::NotOnBase,
            BundleError::Failed(reason) => Self::Bundle(reason),
        }
    }
}

impl From<ReleaseError> for RunEnd {
    fn from(error: ReleaseError) -> Self {
        Self::Crashed {
            reason: error.to_string(),
        }
    }
}

pub async fn run<E, A, B, G, H>(
    inner: &Inner<E, A, B, G, H>,
    spec: ReleaseSpec,
) -> PortResult<ReleaseRun>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
    G: ModelGateway + 'static,
    H: Host,
{
    // Refused while the runner stops: the next start runs the release again.
    let (stop, done) = inner
        .register(&spec.run)
        .map_err(|e| PortError::Transient(Box::new(e)))?;
    let started_at = jiff::Timestamp::now();
    // Recorded before anything is prepared: a purge finds the run's workspace from it.
    let recorded = inner
        .artifacts
        .save_release_manifest(&ReleaseManifest {
            run: spec.run.clone(),
            repo: spec.target.repo.clone(),
            version: spec.version.clone(),
            workspace: spec.workspace,
            started_at,
        })
        .await;
    let run_dir = match recorded.and_then(|()| inner.shared.run_dir(&spec.run)) {
        Ok(dir) => dir,
        Err(error) => {
            inner.unregister(&spec.run, &done);
            return Err(error);
        }
    };
    remove_dir(run_dir.clone()).await;
    info!(run = %spec.run, repo = %spec.target.repo, version = %spec.version, "release starting");
    let released = release(inner, &spec, &run_dir, started_at, &stop).await;
    remove_dir(run_dir).await;
    inner.unregister(&spec.run, &done);
    match &released {
        Ok(run) => {
            info!(run = %spec.run, end = ?run.end, tokens = run.usage.tokens.0, cost = ?run.usage.cost, "release run ended");
        }
        Err(error) => warn!(run = %spec.run, %error, "release failed"),
    }
    released
}

async fn release<E, A, B, G, H>(
    inner: &Inner<E, A, B, G, H>,
    spec: &ReleaseSpec,
    run_dir: &Path,
    started_at: jiff::Timestamp,
    stop: &CancellationToken,
) -> PortResult<ReleaseRun>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
    G: ModelGateway + 'static,
    H: Host,
{
    let shared = &inner.shared;
    let target = &spec.target;
    let prepared = async {
        let workspace = shared
            .workspace(run_dir, target, Some(&target.checkout), true)
            .await?;
        let engine_state = inner.artifacts.engine_state_dir(&spec.run).await?;
        let layout = shared.layout(
            &spec.run,
            Role::Releaser,
            run_dir,
            workspace,
            None,
            engine_state,
        );
        let gateway = inner
            .gateway
            .open(&spec.run, &spec.model, spec.budget)
            .await?;
        let invocation =
            inner
                .engine
                .release_invocation(spec, &inner.host.dirs(&layout).engine_state, &gateway);
        write_files(&layout.engine_state, &invocation.files).await?;
        let place = inner
            .host
            .prepare(&shared.git, &layout, invocation, shared.run_env())
            .await?;
        PortResult::Ok((layout, place))
    };
    let prepared = tokio::select! {
        prepared = prepared => prepared,
        () = stop.cancelled() => Err(stopped()),
    };
    let (layout, place) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            inner.close_gateway(&spec.run, Usage::default()).await;
            return Err(error);
        }
    };
    let released = release_in(inner, spec, &layout, started_at, &place, stop).await;
    place.close().await;
    let known = released
        .as_ref()
        .map_or_else(|_| Usage::default(), |run| run.usage);
    let usage = inner.close_gateway(&spec.run, known).await;
    released.map(|run| ReleaseRun {
        end: charged(run.end, usage, spec.budget),
        usage,
        ..run
    })
}

/// Runs the releaser in `place` to its end, and bundles its commit once it is done.
async fn release_in<E, A, B, G, H>(
    inner: &Inner<E, A, B, G, H>,
    spec: &ReleaseSpec,
    layout: &Layout,
    started_at: jiff::Timestamp,
    place: &H::Place,
    stop: &CancellationToken,
) -> PortResult<ReleaseRun>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
    G: ModelGateway + 'static,
    H: Host,
{
    let shared = &inner.shared;
    let started = match place.spawn().await {
        Ok(process) => Output::new(process, &layout.engine_state).await,
        Err(error) => Err(error),
    };
    let output = started.map_err(RunError::Spawn)?;
    let mut usage = Usage::default();
    let mut end = follow(
        inner.engine.reader(Role::Releaser),
        output,
        (&inner.gateway, &spec.run, spec.budget, &mut usage),
        shared.config.release_timeout,
        shared.config.stop_grace,
        stop,
    )
    .await?;
    let mut bundled = None;
    if matches!(
        end,
        RunEnd::Finished {
            outcome: Outcome::Releaser(ReleaserOutcome::Done { .. })
        }
    ) {
        match bundle(inner, spec, &layout.run_dir, place).await {
            Ok(bundle) => bundled = Some(bundle),
            Err(error) => end = error.into(),
        }
    }
    Ok(ReleaseRun {
        end,
        bundle: bundled,
        usage,
        started_at,
        ended_at: jiff::Timestamp::now(),
    })
}

/// Reads the releaser's output until it ends, spends the budget the gateway counts against
/// the run, `timeout` passes or the runner stops it; returns how it ended, and keeps in
/// `usage` what the gateway counted.
async fn follow(
    mut reader: impl StreamReader,
    mut output: Output<impl Process>,
    (gateway, run, budget, usage): (&impl ModelGateway, &RunId, Amount, &mut Usage),
    timeout: Duration,
    grace: Duration,
    stop: &CancellationToken,
) -> PortResult<RunEnd> {
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut ending = None;
    loop {
        tokio::select! {
            biased;
            () = stop.cancelled() => {
                output.process.stop(grace).await;
                return Err(stopped());
            }
            () = &mut deadline => {
                output.process.stop(grace).await;
                return Ok(ReleaseError::Timeout.into());
            }
            used = gateway.used(run, *usage) => {
                *usage = used;
                if ending.is_none() && usage.spends(budget) {
                    output.process.stop(grace).await;
                    return Ok(RunEnd::BudgetSpent);
                }
            }
            line = output.next_line() => match line {
                Ok(Some(line)) => {
                    match reader.read_line(&line) {
                        Ok(Some(event)) => {
                            if let Some(end) = ended(event) {
                                ending = Some(end);
                            }
                        }
                        Ok(None) => {}
                        Err(error) => ending = Some(ReleaseError::Crashed(error.to_string()).into()),
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let reason = format!("unreadable engine output: {error}");
                    ending = Some(ReleaseError::Crashed(reason).into());
                    break;
                }
            },
        }
    }
    let (status, stderr) = output.process.wait().await;
    debug!(?status, "releaser exited");
    Ok(ending.unwrap_or_else(|| {
        ReleaseError::Crashed(match status {
            Ok(status) => format!("the engine exited ({status}): {stderr}"),
            Err(error) => format!("the engine was lost: {error}"),
        })
        .into()
    }))
}

/// How the releaser ended, once an event says so.
fn ended(event: EngineEvent) -> Option<RunEnd> {
    match event {
        EngineEvent::Finished { outcome, .. } => Some(match outcome {
            Outcome::Releaser(_) => RunEnd::Finished { outcome },
            other => {
                ReleaseError::Crashed(format!("the engine answered as the {:?}", other.role()))
                    .into()
            }
        }),
        EngineEvent::Stopped { reason, .. } => Some(match reason {
            StopReason::BudgetSpent => RunEnd::BudgetSpent,
            StopReason::Error(reason) => ReleaseError::Crashed(reason).into(),
        }),
        EngineEvent::SessionStarted { .. } | EngineEvent::Activity { .. } => None,
    }
}

/// Saves the bundle of the release commit, on the release branch, as the run's.
async fn bundle<E, A, B, G, H>(
    inner: &Inner<E, A, B, G, H>,
    spec: &ReleaseSpec,
    run_dir: &Path,
    place: &H::Place,
) -> Result<Bundle, ReleaseError>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
    G: ModelGateway + 'static,
    H: Host,
{
    let base = &spec.target.base;
    let branch = Release {
        repo: spec.target.repo.clone(),
        version: spec.version.clone(),
    }
    .branch();
    let path = run_dir.join(crate::BUNDLE);
    let tip = place
        .bundle(&inner.shared.git, &branch, base, &path)
        .await?;
    inner
        .artifacts
        .save_bundle(&spec.run, &path)
        .await
        .map_err(|e| ReleaseError::Bundle(e.to_string()))?;
    Ok(Bundle {
        base: base.clone(),
        tip,
    })
}
