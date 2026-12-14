//! A release run: the engine as the releaser, in a workspace on the default branch prepared
//! like an author's, run to its end.

use std::path::Path;
use std::time::Duration;

use domain::outcome::{Outcome, ReleaserOutcome, Role};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::Broker;
use domain::ports::engine::{Engine, EngineEvent, StopReason};
use domain::ports::{PortError, PortResult};
use domain::release::Release;
use domain::run::{Bundle, ReleaseRun, ReleaseSpec, RunEnd, Usd};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::env::BaseEnv;
use crate::process::EngineProcess;
use crate::{Inner, RunError, env, remove_dir};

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

impl From<ReleaseError> for RunEnd {
    fn from(error: ReleaseError) -> Self {
        Self::Crashed {
            reason: error.to_string(),
        }
    }
}

pub async fn run<E, A, B>(inner: &Inner<E, A, B>, spec: ReleaseSpec) -> PortResult<ReleaseRun>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
{
    // Refused while the runner stops: the next start runs the release again.
    let (stop, done) = inner
        .register(&spec.run)
        .map_err(|e| PortError::Transient(Box::new(e)))?;
    let run_dir = match inner.shared.run_dir(&spec.run) {
        Ok(dir) => dir,
        Err(error) => {
            inner.unregister(&spec.run, &done);
            return Err(error);
        }
    };
    remove_dir(run_dir.clone()).await;
    info!(run = %spec.run, repo = %spec.target.repo, version = %spec.version, "release starting");
    let released = release(inner, &spec, &run_dir, &stop).await;
    remove_dir(run_dir).await;
    inner.unregister(&spec.run, &done);
    match &released {
        Ok(run) => info!(run = %spec.run, end = ?run.end, cost = run.cost.0, "release run ended"),
        Err(error) => warn!(run = %spec.run, %error, "release failed"),
    }
    released
}

async fn release<E, A, B>(
    inner: &Inner<E, A, B>,
    spec: &ReleaseSpec,
    run_dir: &Path,
    stop: &CancellationToken,
) -> PortResult<ReleaseRun>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
{
    let shared = &inner.shared;
    let target = &spec.target;
    let prepared = async {
        let workspace = shared
            .workspace(run_dir, target, Some(&target.checkout), true)
            .await?;
        let mise_env = shared.mise(&workspace).await?;
        PortResult::Ok((workspace, mise_env))
    };
    let (workspace, mise_env) = tokio::select! {
        prepared = prepared => prepared?,
        () = stop.cancelled() => return Err(stopped()),
    };
    let engine_state = inner.artifacts.engine_state_dir(&spec.run).await?;
    let invocation = inner.engine.release_invocation(spec, &engine_state);
    let mut env = BaseEnv::inherited();
    env.extend(mise_env);
    env.extend(env::passed_through(&shared.config.pass_env));
    env.extend(shared.base_env.isolation());
    let started_at = jiff::Timestamp::now();
    let process = EngineProcess::spawn(invocation, env, &workspace, &engine_state)
        .await
        .map_err(RunError::Spawn)?;
    let (end, cost) = follow(
        &inner.engine,
        process,
        shared.config.release_timeout,
        shared.config.stop_grace,
        stop,
    )
    .await;
    let mut end = end?;
    let mut bundled = None;
    if matches!(
        end,
        RunEnd::Finished {
            outcome: Outcome::Releaser(ReleaserOutcome::Done { .. })
        }
    ) {
        match bundle(inner, spec, run_dir, &workspace).await {
            Ok(bundle) => bundled = Some(bundle),
            Err(error) => end = error.into(),
        }
    }
    Ok(ReleaseRun {
        end,
        bundle: bundled,
        cost,
        started_at,
        ended_at: jiff::Timestamp::now(),
    })
}

/// Reads the releaser's output until it ends, `timeout` passes or the runner stops it; returns
/// how it ended and what it spent.
async fn follow<E: Engine>(
    engine: &E,
    mut process: EngineProcess,
    timeout: Duration,
    grace: Duration,
    stop: &CancellationToken,
) -> (PortResult<RunEnd>, Usd) {
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut ending = None;
    let mut cost = Usd::default();
    loop {
        tokio::select! {
            biased;
            () = stop.cancelled() => {
                process.stop(grace).await;
                return (Err(stopped()), cost);
            }
            () = &mut deadline => {
                process.stop(grace).await;
                return (Ok(ReleaseError::Timeout.into()), cost);
            }
            line = process.lines.next_line() => match line {
                Ok(Some(line)) => {
                    process.log_line(&line).await;
                    match engine.read_line(Role::Releaser, &line) {
                        Ok(Some(event)) => {
                            if let Some((end, spent)) = ended(event) {
                                ending = Some(end);
                                cost = spent;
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
    let (status, stderr) = process.wait().await;
    debug!(?status, "releaser exited");
    let ending = ending.unwrap_or_else(|| {
        ReleaseError::Crashed(match status {
            Ok(status) => format!("the engine exited ({status}): {stderr}"),
            Err(error) => format!("the engine was lost: {error}"),
        })
        .into()
    });
    (Ok(ending), cost)
}

/// How the releaser ended, once an event says so.
fn ended(event: EngineEvent) -> Option<(RunEnd, Usd)> {
    match event {
        EngineEvent::Finished { outcome, cost, .. } => {
            let ending = match outcome {
                Outcome::Releaser(_) => RunEnd::Finished { outcome },
                other => {
                    ReleaseError::Crashed(format!("the engine answered as the {:?}", other.role()))
                        .into()
                }
            };
            Some((ending, cost))
        }
        EngineEvent::Stopped { reason, cost, .. } => {
            let end = match reason {
                StopReason::BudgetSpent => RunEnd::BudgetSpent,
                StopReason::Error(reason) => ReleaseError::Crashed(reason).into(),
            };
            Some((end, cost))
        }
        EngineEvent::SessionStarted { .. } | EngineEvent::Activity { .. } => None,
    }
}

/// Saves the bundle of the release commit, on the release branch, as the run's.
async fn bundle<E, A, B>(
    inner: &Inner<E, A, B>,
    spec: &ReleaseSpec,
    run_dir: &Path,
    workspace: &Path,
) -> Result<Bundle, ReleaseError>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
{
    let git = &inner.shared.git;
    let base = &spec.target.base;
    let tip = git
        .head(workspace)
        .await
        .map_err(|e| ReleaseError::Bundle(e.to_string()))?;
    if tip == *base {
        return Err(ReleaseError::NothingCommitted);
    }
    if !git.is_ancestor(workspace, base, &tip).await {
        return Err(ReleaseError::NotOnBase);
    }
    let branch = Release {
        repo: spec.target.repo.clone(),
        version: spec.version.clone(),
    }
    .branch();
    let path = run_dir.join(crate::BUNDLE);
    git.bundle(workspace, &branch, base, &tip, &path)
        .await
        .map_err(|e| ReleaseError::Bundle(e.to_string()))?;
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
