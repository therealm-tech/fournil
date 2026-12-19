//! Runs the engine as a child process in a local workspace.

mod env;
mod git;
mod prepare;
mod process;
mod release;
mod tree;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::outcome::{AuthorOutcome, Outcome, Role};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::{Broker, BrokerAccess, Grant};
use domain::ports::engine::{Engine, EngineEvent, StopReason};
use domain::ports::runner::Runner;
use domain::ports::{PortError, PortResult};
use domain::run::{
    Bundle, Manifest, MirrorHead, ReleaseRun, ReleaseSpec, RunDirs, RunEnd, RunId, RunSpec,
    SessionId,
};
use domain::ticket::TicketId;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};

use crate::env::BaseEnv;
use crate::git::Git;
use crate::process::EngineProcess;

const RUNS: &str = "runs";
const BUNDLE: &str = "bundle";
/// The run's home: the agent's shell commands lose `GIT_CONFIG_GLOBAL` to Claude Code's
/// environment scrub, and would read the git configuration of fournil's account from its own.
const HOME: &str = "home";
/// How much of a failing command's output a reason keeps.
const TAIL_BYTES: usize = 2000;

/// The end of `text`, short enough to go into a manifest or an error.
fn tail(text: &str) -> String {
    let text = text.trim();
    let mut start = text.len().saturating_sub(TAIL_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

pub use domain::config::GitIdentity;

#[derive(Debug, Clone)]
pub struct LocalRunnerConfig {
    /// Holds the repositories' caches and each run's directory while it runs.
    pub root: PathBuf,
    pub git: PathBuf,
    pub mise: PathBuf,
    /// The variables of fournil's environment the engine receives, its model provider's
    /// credentials among them.
    pub pass_env: Vec<String>,
    /// The directory each run's home starts as a copy of; an empty home when unset.
    pub home: Option<PathBuf>,
    /// Variables every run's engine gets, over all the others.
    pub env: Vec<(String, String)>,
    pub identity: GitIdentity,
    /// How long an engine asked to stop has before it is killed.
    pub stop_grace: Duration,
    /// How long a release run may take.
    pub release_timeout: Duration,
}

impl LocalRunnerConfig {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            git: PathBuf::from("git"),
            mise: PathBuf::from("mise"),
            pass_env: Vec::new(),
            home: None,
            env: Vec::new(),
            identity: GitIdentity::default(),
            stop_grace: Duration::from_secs(10),
            release_timeout: Duration::from_mins(30),
        }
    }
}

/// What the parts of a run share: the configuration, git, and a turn per repository cache.
struct Shared {
    config: LocalRunnerConfig,
    git: Git,
    base_env: BaseEnv,
    fetch_locks: tokio::sync::Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
}

impl Shared {
    fn run_dir(&self, run: &RunId) -> PortResult<PathBuf> {
        tree::run_dir(&self.config.root.join(RUNS), &run.0)
    }

    /// The engine's environment, in a home of the run's own, `mise_env` giving the
    /// repository's tools, the operator's variables over everything else.
    async fn engine_env(&self, run_dir: &Path, mise_env: env::Env) -> PortResult<env::Env> {
        let home = run_dir.join(HOME);
        tree::seed_home(self.config.home.as_deref(), &home)
            .await
            .map_err(|e| PortError::Other(e.into()))?;
        let mut env = BaseEnv::inherited();
        env.extend(env::mise_dirs());
        env.extend(mise_env);
        env.extend(env::passed_through(&self.config.pass_env));
        env.extend(self.base_env.isolation());
        env.push(("HOME".to_owned(), home.display().to_string()));
        env.extend(self.config.env.iter().cloned());
        Ok(env)
    }
}

async fn remove_dir(dir: PathBuf) {
    let removed = tokio::task::spawn_blocking(move || tree::remove(&dir).map(|()| dir)).await;
    match removed {
        Ok(Ok(dir)) => debug!(dir = %dir.display(), "run directory removed"),
        Ok(Err(error)) => warn!(%error, "cannot remove a run directory"),
        Err(error) => warn!(%error, "cannot remove a run directory"),
    }
}

struct Active {
    stop: CancellationToken,
    done: watch::Receiver<bool>,
}

#[derive(Debug, thiserror::Error)]
enum RunError {
    #[error("the run {0} is already active")]
    AlreadyActive(RunId),
    #[error("the runner is stopping")]
    Stopping,
    #[error("cancelled while preparing")]
    Cancelled,
    #[error("no run of {ticket} holds the session {session}")]
    NoSession { ticket: TicketId, session: String },
    #[error("cannot start the engine: {0}")]
    Spawn(std::io::Error),
}

impl From<RunError> for PortError {
    fn from(error: RunError) -> Self {
        match error {
            RunError::NoSession { .. } => Self::NotFound(error.to_string()),
            _ => Self::Other(Box::new(error)),
        }
    }
}

struct Inner<E, A, B> {
    shared: Shared,
    engine: E,
    artifacts: A,
    broker: B,
    active: Mutex<HashMap<RunId, Active>>,
    tasks: TaskTracker,
    stopping: AtomicBool,
}

/// A runner starting each engine as a child process of fournil, in a directory of its own
/// under the configured root. It is not a sandbox: the agent runs as fournil's user.
pub struct LocalRunner<E, A, B> {
    inner: Arc<Inner<E, A, B>>,
}

impl<E, A, B> Clone for LocalRunner<E, A, B> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// A run whose engine is running.
struct Launched {
    process: EngineProcess,
    manifest: Manifest,
    run_dir: PathBuf,
    workspace: PathBuf,
}

impl<E, A, B> LocalRunner<E, A, B>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
{
    /// A runner whose author runs reach `broker` when their spec names a project.
    pub fn new(config: LocalRunnerConfig, engine: E, artifacts: A, broker: B) -> Self {
        let base_env = BaseEnv::new(config.identity.clone());
        Self {
            inner: Arc::new(Inner {
                shared: Shared {
                    git: Git::new(config.git.clone(), base_env.clone()),
                    base_env,
                    config,
                    fetch_locks: tokio::sync::Mutex::default(),
                },
                engine,
                artifacts,
                broker,
                active: Mutex::default(),
                tasks: TaskTracker::new(),
                stopping: AtomicBool::new(false),
            }),
        }
    }

    /// Stops every engine and waits for them, when fournil stops. Their manifests keep no
    /// end: the next scheduler resumes their sessions.
    pub async fn shutdown(&self) {
        self.inner.stopping.store(true, Ordering::SeqCst);
        for active in self.inner.lock_active().values() {
            active.stop.cancel();
        }
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
        info!("runner stopped");
    }
}

impl<E, A, B> Inner<E, A, B>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
{
    fn lock_active(&self) -> std::sync::MutexGuard<'_, HashMap<RunId, Active>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn register(&self, run: &RunId) -> Result<(CancellationToken, watch::Sender<bool>), RunError> {
        let mut active = self.lock_active();
        if self.stopping.load(Ordering::SeqCst) {
            return Err(RunError::Stopping);
        }
        if active.contains_key(run) {
            return Err(RunError::AlreadyActive(run.clone()));
        }
        let stop = CancellationToken::new();
        let (done_tx, done) = watch::channel(false);
        active.insert(
            run.clone(),
            Active {
                stop: stop.clone(),
                done,
            },
        );
        Ok((stop, done_tx))
    }

    fn unregister(&self, run: &RunId, done: &watch::Sender<bool>) {
        self.broker.close(run);
        self.lock_active().remove(run);
        done.send_replace(true);
    }

    /// Gives the new run the engine state of the run that holds `session`.
    async fn seed(&self, spec: &RunSpec, session: &SessionId, into: &Path) -> PortResult<()> {
        let runs = self.artifacts.manifests(&spec.ticket).await?;
        let previous = runs
            .iter()
            .rev()
            .find(|m| m.run != spec.run && m.session.as_ref() == Some(session))
            .ok_or_else(|| RunError::NoSession {
                ticket: spec.ticket.clone(),
                session: session.0.clone(),
            })?;
        let from = self.artifacts.engine_state_dir(&previous.run).await?;
        let into = into.to_owned();
        tokio::task::spawn_blocking(move || tree::copy(&from, &into))
            .await
            .map_err(|e| PortError::Other(e.into()))?
            .map_err(|e| PortError::Other(e.into()))?;
        debug!(run = %spec.run, from = %previous.run, session = %session.0, "engine state seeded");
        Ok(())
    }

    /// The run's access to its project's broker, when its spec names one.
    async fn open_broker(&self, spec: &RunSpec) -> PortResult<Option<BrokerAccess>> {
        let Some(project) = &spec.broker_project else {
            return Ok(None);
        };
        let grant = Grant {
            project: project.clone(),
            ticket: spec.ticket.clone(),
            run: spec.run.clone(),
            role: spec.role,
            milestone: spec.milestone.clone(),
        };
        self.broker.open(grant).await.map(Some)
    }

    async fn launch(&self, spec: &RunSpec, run_dir: &Path) -> PortResult<Launched> {
        let engine_state = self.artifacts.engine_state_dir(&spec.run).await?;
        if let Some(session) = &spec.resume {
            self.seed(spec, session, &engine_state).await?;
        }
        let shared = &self.shared;
        // Only the author commits; the other roles look at the commit they are given.
        let branch = (spec.role == Role::Author).then(|| spec.ticket.branch());
        let workspace = shared
            .workspace(run_dir, &spec.workspace.target, branch.as_deref(), false)
            .await?;
        let mirrors = shared.mirrors(run_dir, &spec.workspace.mirrors).await?;
        let mise_env = shared.mise(&workspace).await?;
        let dirs = RunDirs {
            workspace: workspace.clone(),
            engine_state: engine_state.clone(),
            mirrors,
        };
        let broker = self.open_broker(spec).await?;
        let invocation = self.engine.invocation(spec, &dirs, broker.as_ref());
        let mut manifest = Manifest {
            run: spec.run.clone(),
            ticket: spec.ticket.clone(),
            role: spec.role,
            milestone: spec.milestone.clone(),
            model: spec.model.clone(),
            base: spec.workspace.target.base.clone(),
            mirrors: spec
                .workspace
                .mirrors
                .iter()
                .map(|m| MirrorHead {
                    repo: m.repo.clone(),
                    head: m.head.clone(),
                })
                .collect(),
            session: spec.resume.clone(),
            usage: domain::budget::Usage::default(),
            started_at: jiff::Timestamp::now(),
            ended_at: None,
            end: None,
            bundle: None,
        };
        self.artifacts.save_manifest(&manifest).await?;
        let env = shared.engine_env(run_dir, mise_env).await?;
        match EngineProcess::spawn(invocation, env, &workspace, &engine_state).await {
            Ok(process) => Ok(Launched {
                process,
                manifest,
                run_dir: run_dir.to_owned(),
                workspace,
            }),
            Err(error) => {
                manifest.end = Some(RunEnd::Crashed {
                    reason: format!("cannot start the engine: {error}"),
                });
                manifest.ended_at = Some(jiff::Timestamp::now());
                self.artifacts.save_manifest(&manifest).await?;
                Err(RunError::Spawn(error).into())
            }
        }
    }

    async fn save(&self, manifest: &Manifest) {
        if let Err(error) = self.artifacts.save_manifest(manifest).await {
            warn!(run = %manifest.run, %error, "cannot save the manifest");
        }
    }

    /// Follows the engine until it ends or is stopped, then records how the run ended.
    async fn watch(
        self: Arc<Self>,
        spec: RunSpec,
        launched: Launched,
        stop: CancellationToken,
        done: watch::Sender<bool>,
    ) {
        let Launched {
            mut process,
            mut manifest,
            run_dir,
            workspace,
        } = launched;
        let mut ending = None;
        let mut unreadable = None;
        let stop = loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => break Some(Stop::Cancelled),
                line = process.lines.next_line() => match line {
                    Ok(Some(line)) => {
                        process.log_line(&line).await;
                        match self.engine.read_line(spec.role, &line) {
                            Ok(Some(event)) => {
                                if let Some(end) = self.follow(&mut manifest, event).await {
                                    ending = Some(end);
                                } else if manifest.usage.spends(spec.budget) {
                                    break Some(Stop::BudgetSpent);
                                }
                            }
                            Ok(None) => {}
                            Err(error) => unreadable = Some(error.to_string()),
                        }
                    }
                    Ok(None) => break None,
                    Err(error) => {
                        unreadable = Some(format!("unreadable engine output: {error}"));
                        break None;
                    }
                },
            }
        };
        let end = if let Some(stop) = stop {
            process.stop(self.shared.config.stop_grace).await;
            match stop {
                Stop::BudgetSpent => {
                    info!(run = %spec.run, budget = %spec.budget, "the run spent its budget, stopping it");
                    Some(RunEnd::BudgetSpent)
                }
                Stop::Cancelled => {
                    (!self.stopping.load(Ordering::SeqCst)).then_some(RunEnd::Cancelled)
                }
            }
        } else {
            let (status, stderr) = process.wait().await;
            let end = match (unreadable, ending) {
                (Some(reason), _) => RunEnd::Crashed { reason },
                (None, Some(end)) => end,
                (None, None) => RunEnd::Crashed {
                    reason: match status {
                        Ok(status) => {
                            format!("the engine exited ({status}) with no outcome: {stderr}")
                        }
                        Err(error) => format!("the engine was lost: {error}"),
                    },
                },
            };
            Some(
                self.with_bundle(&spec, &mut manifest, &run_dir, &workspace, end)
                    .await,
            )
        };
        if let Some(end) = end {
            info!(run = %spec.run, ticket = %spec.ticket, ?end, tokens = manifest.usage.tokens.0, cost = ?manifest.usage.cost, "run ended");
            manifest.end = Some(end);
            manifest.ended_at = Some(jiff::Timestamp::now());
        } else {
            info!(run = %spec.run, "run stopped with fournil");
        }
        self.save(&manifest).await;
        remove_dir(run_dir).await;
        self.unregister(&spec.run, &done);
    }

    /// Applies one engine event to the manifest; returns how the run ends once the engine
    /// says so.
    async fn follow(&self, manifest: &mut Manifest, event: EngineEvent) -> Option<RunEnd> {
        match event {
            EngineEvent::SessionStarted { session } => {
                debug!(run = %manifest.run, session = %session.0, "session started");
                manifest.session = Some(session);
                self.save(manifest).await;
                None
            }
            EngineEvent::Activity { summary } => {
                debug!(run = %manifest.run, %summary, "engine activity");
                None
            }
            EngineEvent::Used { usage } => {
                debug!(run = %manifest.run, tokens = usage.tokens.0, cost = ?usage.cost, "usage so far");
                manifest.usage = usage;
                self.save(manifest).await;
                None
            }
            EngineEvent::Finished {
                outcome,
                session,
                usage,
            } => {
                manifest.session = Some(session);
                manifest.usage = usage;
                Some(RunEnd::Finished { outcome })
            }
            EngineEvent::Stopped {
                reason,
                session,
                usage,
            } => {
                if session.is_some() {
                    manifest.session = session;
                }
                manifest.usage = usage;
                Some(match reason {
                    StopReason::BudgetSpent => RunEnd::BudgetSpent,
                    StopReason::Error(reason) => RunEnd::Crashed { reason },
                })
            }
        }
    }

    /// Bundles the commits of an author's `done`: without them, the run did not finish.
    async fn with_bundle(
        &self,
        spec: &RunSpec,
        manifest: &mut Manifest,
        run_dir: &Path,
        workspace: &Path,
        end: RunEnd,
    ) -> RunEnd {
        if !matches!(
            end,
            RunEnd::Finished {
                outcome: Outcome::Author(AuthorOutcome::Done { .. })
            }
        ) {
            return end;
        }
        let base = &spec.workspace.target.base;
        match self
            .bundle(workspace, &spec.ticket.branch(), base, run_dir, &spec.run)
            .await
        {
            Ok(bundle) => {
                manifest.bundle = Some(bundle);
                end
            }
            Err(reason) => RunEnd::Crashed { reason },
        }
    }

    async fn bundle(
        &self,
        workspace: &Path,
        branch: &str,
        base: &domain::run::CommitId,
        run_dir: &Path,
        run: &RunId,
    ) -> Result<Bundle, String> {
        let git = &self.shared.git;
        let tip = git.head(workspace).await.map_err(|e| e.to_string())?;
        if tip == *base {
            return Err("the agent ended with done but committed nothing".to_owned());
        }
        if !git.is_ancestor(workspace, base, &tip).await {
            return Err(format!("the agent's commits are not on top of {base}"));
        }
        let path = run_dir.join(BUNDLE);
        git.bundle(workspace, branch, base, &tip, &path)
            .await
            .map_err(|e| e.to_string())?;
        self.artifacts
            .save_bundle(run, &path)
            .await
            .map_err(|e| e.to_string())?;
        debug!(%run, %tip, "bundle saved");
        Ok(Bundle {
            base: base.clone(),
            tip,
        })
    }
}

impl<E, A, B> Runner for LocalRunner<E, A, B>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    B: Broker + 'static,
{
    async fn start(&self, spec: RunSpec) -> PortResult<()> {
        let inner = &self.inner;
        let (stop, done) = inner.register(&spec.run)?;
        let run_dir = match inner.shared.run_dir(&spec.run) {
            Ok(dir) => dir,
            Err(error) => {
                inner.unregister(&spec.run, &done);
                return Err(error);
            }
        };
        remove_dir(run_dir.clone()).await;
        info!(run = %spec.run, ticket = %spec.ticket, role = ?spec.role, "run starting");
        let launched = tokio::select! {
            launched = inner.launch(&spec, &run_dir) => launched,
            () = stop.cancelled() => Err(RunError::Cancelled.into()),
        };
        match launched {
            Ok(launched) => {
                let watcher = Arc::clone(inner).watch(spec, launched, stop, done);
                inner.tasks.spawn(watcher);
                Ok(())
            }
            Err(error) => {
                warn!(run = %spec.run, %error, "run not started");
                remove_dir(run_dir).await;
                inner.unregister(&spec.run, &done);
                Err(error)
            }
        }
    }

    fn list_active(&self) -> impl Future<Output = PortResult<Vec<RunId>>> + Send {
        let mut runs: Vec<_> = self.inner.lock_active().keys().cloned().collect();
        runs.sort();
        std::future::ready(Ok(runs))
    }

    async fn cancel(&self, run: &RunId) -> PortResult<()> {
        let active = self
            .inner
            .lock_active()
            .get(run)
            .map(|a| (a.stop.clone(), a.done.clone()));
        let Some((stop, mut done)) = active else {
            debug!(%run, "nothing to cancel");
            return Ok(());
        };
        stop.cancel();
        let _ = done.wait_for(|done| *done).await;
        info!(%run, "run cancelled");
        Ok(())
    }

    async fn release(&self, spec: ReleaseSpec) -> PortResult<ReleaseRun> {
        release::run(&self.inner, spec).await
    }
}

/// Why the runner stopped an engine before it ended.
enum Stop {
    Cancelled,
    /// The usage it reported spent the run's budget.
    BudgetSpent,
}

#[cfg(test)]
mod tests;
