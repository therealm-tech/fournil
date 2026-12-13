//! A release run: the repository's own `scripts/release.sh app <version>`, with no engine and
//! no model, in a workspace prepared like an agent's.

use std::path::Path;
use std::process::Stdio;

use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::Broker;
use domain::ports::engine::Engine;
use domain::ports::{PortError, PortResult};
use domain::release::Release;
use domain::run::{Bundle, ReleaseSpec};
use tokio::process::Command;
use tracing::{debug, info, warn};

use crate::env::BaseEnv;
use crate::{Inner, remove_dir, tail};

const SCRIPT: &str = "scripts/release.sh";

#[derive(Debug, thiserror::Error)]
enum ReleaseError {
    #[error("cannot run {SCRIPT}: {0}")]
    Spawn(std::io::Error),
    #[error("{SCRIPT} failed ({status}): {output}")]
    Failed { status: String, output: String },
    #[error("{SCRIPT} ran past its timeout")]
    Timeout,
    #[error("{SCRIPT} committed nothing: {output}")]
    NothingCommitted { output: String },
    #[error("{SCRIPT} left a commit that is not on top of the base commit")]
    NotOnBase,
    #[error("cannot bundle the release commit: {0}")]
    Bundle(String),
}

impl From<ReleaseError> for PortError {
    fn from(error: ReleaseError) -> Self {
        Self::Other(Box::new(error))
    }
}

pub async fn run<E, A, B>(inner: &Inner<E, A, B>, spec: ReleaseSpec) -> PortResult<Bundle>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
{
    let run_dir = inner.shared.run_dir(&spec.run)?;
    remove_dir(run_dir.clone()).await;
    info!(run = %spec.run, repo = %spec.target.repo, version = %spec.version, "release starting");
    let released = release(inner, &spec, &run_dir).await;
    remove_dir(run_dir).await;
    match &released {
        Ok(bundle) => info!(run = %spec.run, tip = %bundle.tip, "release committed"),
        Err(error) => warn!(run = %spec.run, %error, "release failed"),
    }
    released
}

async fn release<E, A, B>(
    inner: &Inner<E, A, B>,
    spec: &ReleaseSpec,
    run_dir: &Path,
) -> PortResult<Bundle>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
{
    let shared = &inner.shared;
    let target = &spec.target;
    let workspace = shared
        .workspace(run_dir, target, Some(&target.checkout), true)
        .await?;
    let mut env = BaseEnv::inherited();
    env.extend(shared.mise(&workspace).await?);
    env.extend(shared.base_env.isolation());
    let output = script(
        &workspace,
        &spec.version.to_string(),
        env,
        shared.config.release_timeout,
    )
    .await?;
    let git = &shared.git;
    let tip = git.head(&workspace).await?;
    if tip == target.base {
        return Err(ReleaseError::NothingCommitted { output }.into());
    }
    if !git.is_ancestor(&workspace, &target.base, &tip).await {
        return Err(ReleaseError::NotOnBase.into());
    }
    let branch = Release {
        repo: target.repo.clone(),
        version: spec.version.clone(),
    }
    .branch();
    let path = run_dir.join(crate::BUNDLE);
    git.bundle(&workspace, &branch, &target.base, &tip, &path)
        .await
        .map_err(|e| ReleaseError::Bundle(e.to_string()))?;
    inner.artifacts.save_bundle(&spec.run, &path).await?;
    Ok(Bundle {
        base: target.base.clone(),
        tip,
    })
}

/// Runs the script with no terminal, which keeps it from pushing; returns the end of its
/// output.
async fn script(
    workspace: &Path,
    version: &str,
    env: crate::env::Env,
    timeout: std::time::Duration,
) -> Result<String, ReleaseError> {
    let run = Command::new(workspace.join(SCRIPT))
        .args(["app", version])
        .env_clear()
        .envs(env)
        .current_dir(workspace)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(timeout, run)
        .await
        .map_err(|_| ReleaseError::Timeout)?
        .map_err(ReleaseError::Spawn)?;
    let text = tail(&format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    debug!(status = %output.status, output = %text, "release script ended");
    if output.status.success() {
        Ok(text)
    } else {
        Err(ReleaseError::Failed {
            status: output.status.to_string(),
            output: text,
        })
    }
}
