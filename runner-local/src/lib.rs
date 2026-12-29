//! The runner: lays each run out on the operator side, then runs its engine in a host, a child
//! process of fournil here.

mod env;
mod git;
pub mod host;
mod local;
mod prepare;
mod process;
mod session;
mod tree;

use std::collections::{BTreeSet, HashMap};
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::outcome::{AuthorOutcome, Outcome, Role};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::engine::{Engine, EngineEvent, StopReason, StreamReader};
use domain::ports::gateway::{Metered, ModelGateway};
use domain::ports::runner::Runner;
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{Bundle, Manifest, MirrorHead, RunEnd, RunId, RunInput, RunSpec, SessionId};
use domain::ticket::TicketId;
use domain::tools::Tooling;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::env::BaseEnv;
pub use crate::env::Env;
pub use crate::git::{Git, GitError};
use crate::host::{BundleError, Host, Layout, Place, PrepareError, Process, RunEnv, STDOUT_LOG};
pub use crate::local::{Directory, Processes};
use crate::session::Recorder;

const RUNS: &str = "runs";
const BUNDLE: &str = "bundle";
/// The engine's state in a run's directory, gone with it: the store keeps the session.
const ENGINE: &str = "engine";
/// How long storing what a run leaves waits before each new try, when the store fails.
const STORE_RETRIES: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(5),
    Duration::from_secs(20),
];
/// How long one write of what a run leaves may take, its new tries included, and restoring a
/// session: the scheduler waits for the runs it cancels and for those it starts.
const STORE_DEADLINE: Duration = Duration::from_secs(90);
/// How long closing a run's access to its model waits before each new try.
const CLOSE_RETRIES: [Duration; 2] = [Duration::from_millis(500), Duration::from_secs(2)];
/// How much of a failing command's output a reason keeps.
const TAIL_BYTES: usize = 2000;

/// The end of `text`, short enough to go into a manifest or an error.
#[must_use]
pub fn tail(text: &str) -> String {
    let text = text.trim();
    let mut start = text.len().saturating_sub(TAIL_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

pub use domain::config::GitIdentity;

/// The runner's settings on the operator side, whatever the host.
#[derive(Debug, Clone)]
pub struct LocalRunnerConfig {
    /// Holds the repositories' caches and each run's directory while it is laid out and runs.
    pub root: PathBuf,
    pub git: PathBuf,
    /// The variables of fournil's environment the engine receives.
    pub pass_env: Vec<String>,
    /// The directory each run's home starts as a copy of; an empty home when unset.
    pub home: Option<PathBuf>,
    /// Variables every run gets, its engine and its agent's commands, over all the others.
    pub env: Vec<(String, String)>,
    pub identity: GitIdentity,
    /// How long an engine asked to stop has before it is killed.
    pub stop_grace: Duration,
}

impl LocalRunnerConfig {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            git: PathBuf::from("git"),
            pass_env: Vec::new(),
            home: None,
            env: Vec::new(),
            identity: GitIdentity::default(),
            stop_grace: Duration::from_secs(10),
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

    /// What every run gets, whatever the host: git kept away from the configuration of
    /// fournil's account, and the operator's variables over it. The engine alone gets the
    /// variables of fournil's own environment the operator passes through.
    fn run_env(&self) -> RunEnv {
        let mut commands = self.base_env.isolation();
        commands.extend(self.config.env.iter().cloned());
        let mut engine = env::passed_through(&self.config.pass_env);
        engine.extend(commands.iter().cloned());
        RunEnv { engine, commands }
    }

    /// The run, its agent's commands run with `tools`, as laid out in `run_dir`.
    fn layout(
        &self,
        run: &RunId,
        tools: Option<Tooling>,
        run_dir: &Path,
        workspace: PathBuf,
        mirrors: Option<PathBuf>,
        engine_state: PathBuf,
    ) -> Layout {
        Layout {
            run: run.clone(),
            run_dir: run_dir.to_owned(),
            origin: run_dir.join(prepare::ORIGIN),
            workspace,
            mirrors,
            engine_state,
            home: self.config.home.clone(),
            tools,
        }
    }
}

/// Whether the agent of a run of `role` runs commands, with its workspace's tools. The spec check
/// and the reviewer run none, and read a branch agents wrote: nothing of it runs for them.
fn gets_tools(role: Role) -> bool {
    match role {
        Role::Author => true,
        Role::SpecCheck | Role::Reviewer => false,
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> PortResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| PortError::Other(e.into()))?
        .map_err(|e| PortError::Other(e.into()))
}

/// Writes the files an engine asks for into its state, read-only: under a runner whose containers keep the agent's
/// commands apart, its file tools could otherwise change what the engine reads of them.
async fn write_files(engine_state: &Path, files: &[(PathBuf, String)]) -> PortResult<()> {
    let written = async {
        for (path, content) in files {
            let path = engine_state.join(path);
            tokio::fs::write(&path, content).await?;
            tokio::fs::set_permissions(&path, Permissions::from_mode(0o444)).await?;
        }
        Ok::<_, std::io::Error>(())
    };
    written.await.map_err(|e| PortError::Other(e.into()))
}

async fn remove_dir(dir: PathBuf) {
    let removed = tokio::task::spawn_blocking(move || tree::remove(&dir).map(|()| dir)).await;
    match removed {
        Ok(Ok(dir)) => debug!(dir = %dir.display(), "run directory removed"),
        Ok(Err(error)) => warn!(%error, "cannot remove a run directory"),
        Err(error) => warn!(%error, "cannot remove a run directory"),
    }
}

/// Tries `store` again while it fails for a while, within `STORE_DEADLINE`: what a run leaves
/// exists nowhere else once its directory is removed.
async fn insist<T, F>(run: &RunId, store: impl Fn() -> F + Send) -> PortResult<T>
where
    T: Send,
    F: Future<Output = PortResult<T>> + Send,
{
    let mut retries = STORE_RETRIES.iter();
    within_deadline(async {
        loop {
            match store().await {
                Err(PortError::Transient(error)) if let Some(delay) = retries.next() => {
                    warn!(%run, %error, "cannot store what the run left yet, trying again");
                    tokio::time::sleep(*delay).await;
                }
                stored => return stored,
            }
        }
    })
    .await
}

async fn within_deadline<T>(work: impl Future<Output = PortResult<T>>) -> PortResult<T> {
    tokio::time::timeout(STORE_DEADLINE, work)
        .await
        .unwrap_or_else(|_| {
            Err(PortError::Transient(
                "the artifact store took too long".into(),
            ))
        })
}

struct Active {
    stop: CancellationToken,
    /// Its manifest keeps no end.
    interrupted: bool,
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
    #[error("the run's tools are unavailable: {0}")]
    ToolsUnavailable(String),
}

impl From<RunError> for PortError {
    fn from(error: RunError) -> Self {
        match error {
            RunError::NoSession { .. } => Self::NotFound(error.to_string()),
            _ => Self::Other(Box::new(error)),
        }
    }
}

struct Inner<E, A, G, H> {
    shared: Shared,
    host: H,
    engine: E,
    artifacts: A,
    gateway: G,
    active: Mutex<HashMap<RunId, Active>>,
    tasks: TaskTracker,
    stopping: AtomicBool,
}

/// A runner laying each run out in a directory of its own under the configured root, then
/// starting its engine in the host `H`, which reaches its model through the gateway `G`.
pub struct HostRunner<E, A, G, H> {
    inner: Arc<Inner<E, A, G, H>>,
}

/// A runner starting each engine as a child process of fournil. It is not a sandbox: the agent
/// runs as fournil's user.
pub type LocalRunner<E, A, G> = HostRunner<E, A, G, Processes>;

impl<E, A, G, H> Clone for HostRunner<E, A, G, H> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// The engine, and the copy of its output in its state.
struct Output<P> {
    process: P,
    log: OutputLog,
}

/// The copy of the engine's output, up to `MAX_LOG_BYTES`.
struct OutputLog {
    file: tokio::fs::File,
    logged: u64,
}

impl OutputLog {
    async fn keep(&mut self, line: &str) {
        if self.logged >= host::MAX_LOG_BYTES {
            return;
        }
        self.logged += line.len() as u64 + 1;
        let written = async {
            self.file.write_all(line.as_bytes()).await?;
            self.file.write_all(b"\n").await
        };
        if let Err(error) = written.await {
            warn!(%error, "cannot keep the engine's output");
        }
    }
}

impl<P: Process> Output<P> {
    async fn new(process: P, engine_state: &Path) -> std::io::Result<Self> {
        let file = tokio::fs::File::create(engine_state.join(STDOUT_LOG)).await?;
        Ok(Self {
            process,
            log: OutputLog { file, logged: 0 },
        })
    }
}

/// A run whose engine is running.
struct Launched<P: Place> {
    output: Output<P::Process>,
    place: P,
    manifest: Manifest,
    run_dir: PathBuf,
}

/// Stops the engine and keeps what is left of its output; returns the session named there. A
/// stop can land before the runner read all the engine printed.
async fn stop_engine(
    process: impl Process,
    grace: Duration,
    log: &mut OutputLog,
    reader: &mut impl StreamReader,
) -> Option<SessionId> {
    let mut session = None;
    for line in process.stop(grace).await {
        log.keep(&line).await;
        // Not `follow`, which saves the manifest at each of these events: nothing would bound
        // that, before the run's access to its model closes.
        if let Ok(Some(
            EngineEvent::SessionStarted { session: named }
            | EngineEvent::Finished { session: named, .. }
            | EngineEvent::Stopped {
                session: Some(named),
                ..
            },
        )) = reader.read_line(&line)
        {
            session = Some(named);
        }
    }
    session
}

impl<E, A, G> LocalRunner<E, A, G>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    G: ModelGateway + 'static,
{
    /// A runner whose runs reach their model through `gateway`.
    pub fn new(config: LocalRunnerConfig, engine: E, artifacts: A, gateway: G) -> Self {
        let host = Processes::new();
        Self::with_host(config, host, engine, artifacts, gateway)
    }
}

impl<E, A, G, H> HostRunner<E, A, G, H>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    G: ModelGateway + 'static,
    H: Host,
{
    /// A runner starting its engines in `host`, whose runs reach their model through `gateway`.
    pub fn with_host(
        config: LocalRunnerConfig,
        host: H,
        engine: E,
        artifacts: A,
        gateway: G,
    ) -> Self {
        let base_env = BaseEnv::new(config.identity.clone());
        Self {
            inner: Arc::new(Inner {
                shared: Shared {
                    git: Git::new(config.git.clone(), base_env.clone()),
                    base_env,
                    config,
                    fetch_locks: tokio::sync::Mutex::default(),
                },
                host,
                engine,
                artifacts,
                gateway,
                active: Mutex::default(),
                tasks: TaskTracker::new(),
                stopping: AtomicBool::new(false),
            }),
        }
    }

    /// Removes the directories of the runs a killed fournil left, their transcripts included. Call
    /// it before the first run starts.
    pub async fn discard_left_runs(&self) {
        let runs = self.inner.shared.config.root.join(RUNS);
        let Ok(mut left) = tokio::fs::read_dir(&runs).await else {
            return;
        };
        while let Ok(Some(run)) = left.next_entry().await {
            remove_dir(run.path()).await;
        }
    }

    /// The runs going or starting.
    #[must_use]
    pub fn active(&self) -> Vec<RunId> {
        let mut runs: Vec<_> = self.inner.lock_active().keys().cloned().collect();
        runs.sort();
        runs
    }
}

impl<E, A, G, H> Inner<E, A, G, H>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    G: ModelGateway + 'static,
    H: Host,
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
                interrupted: false,
                done,
            },
        );
        Ok((stop, done_tx))
    }

    fn unregister(&self, run: &RunId, done: &watch::Sender<bool>) {
        self.lock_active().remove(run);
        done.send_replace(true);
    }

    /// Gives the new run the files of `session` that the store keeps of the latest run holding
    /// it, and nothing else that run left there. A run charged to another workspace holds none
    /// it may resume.
    async fn seed(&self, spec: &RunSpec, session: &SessionId, into: &Path) -> PortResult<()> {
        let no_session = || RunError::NoSession {
            ticket: spec.ticket.clone(),
            session: session.0.clone(),
        };
        let runs = self.artifacts.manifests(&spec.ticket).await?;
        let holders = runs.iter().rev().filter(|m| {
            m.run != spec.run
                && m.session.as_ref() == Some(session)
                && m.charge
                    .as_ref()
                    .is_none_or(|c| c.workspace == spec.charge.workspace)
        });
        // A run killed right after it resumed the session names it, with none of its files.
        for previous in holders {
            let mut files = self.artifacts.state_files(&previous.run).await?;
            files.retain(|file| tree::plain(file) && self.engine.holds_session(file, session));
            files.truncate(session::MAX_FILES);
            for file in &files {
                session::restore(&self.artifacts, &previous.run, file, into).await?;
            }
            if !files.is_empty() {
                debug!(run = %spec.run, from = %previous.run, session = %session.0, "session seeded");
                return Ok(());
            }
        }
        Err(no_session().into())
    }

    /// Whether the engine's state holds a file of `session`. An engine stopped as it started may
    /// have named one it never wrote, which no run could resume.
    async fn keeps_session(&self, engine_state: &Path, session: &SessionId) -> bool {
        session::files(&self.engine, engine_state, session)
            .await
            .is_ok_and(|files| !files.is_empty())
    }

    /// Lays the run out, readies its place in the host, then starts its engine there.
    async fn launch(&self, spec: &RunSpec, run_dir: &Path) -> PortResult<Launched<H::Place>> {
        let engine_state = run_dir.join(ENGINE);
        tokio::fs::create_dir_all(&engine_state)
            .await
            .map_err(|e| PortError::Other(e.into()))?;
        if let Some(session) = &spec.resume {
            within_deadline(self.seed(spec, session, &engine_state)).await?;
        }
        let shared = &self.shared;
        let owner = spec.charge.workspace;
        // Only the author commits; the other roles look at the commit they are given.
        let branch = (spec.role == Role::Author).then(|| spec.ticket.branch());
        let workspace = shared
            .workspace(owner, run_dir, &spec.workspace.target, branch.as_deref())
            .await?;
        let mirrors = shared
            .mirrors(owner, run_dir, &spec.workspace.mirrors)
            .await?;
        let layout = shared.layout(
            &spec.run,
            gets_tools(spec.role).then(|| spec.tooling.clone()),
            run_dir,
            workspace,
            Some(mirrors),
            engine_state,
        );
        let invocation = self.engine.invocation(spec, &self.host.dirs(&layout));
        write_files(&layout.engine_state, &invocation.files).await?;
        let prepared = self
            .host
            .prepare(&shared.git, &layout, invocation, shared.run_env())
            .await;
        let place = match prepared {
            Ok(place) => place,
            Err(PrepareError::Host(error)) => return Err(error),
            Err(PrepareError::ToolsUnavailable(reason)) => {
                let end = RunEnd::ToolsUnavailable {
                    reason: tail(&reason),
                };
                self.artifacts
                    .save_manifest(&never_started(manifest(spec), end))
                    .await?;
                return Err(RunError::ToolsUnavailable(reason).into());
            }
        };
        match self.start_in(spec, &layout, &place).await {
            Ok((output, manifest)) => Ok(Launched {
                output,
                place,
                manifest,
                run_dir: run_dir.to_owned(),
            }),
            Err(error) => {
                place.close().await;
                Err(error)
            }
        }
    }

    /// Writes the run's first manifest, then starts its engine in `place`.
    async fn start_in(
        &self,
        spec: &RunSpec,
        layout: &Layout,
        place: &H::Place,
    ) -> PortResult<(Output<<H::Place as Place>::Process>, Manifest)> {
        let manifest = manifest(spec);
        self.artifacts.save_manifest(&manifest).await?;
        let started = match place.spawn().await {
            Ok(process) => Output::new(process, &layout.engine_state).await,
            Err(error) => Err(error),
        };
        match started {
            Ok(output) => Ok((output, manifest)),
            Err(error) => {
                let end = RunEnd::Crashed {
                    reason: format!("cannot start the engine: {error}"),
                };
                self.artifacts
                    .save_manifest(&never_started(manifest, end))
                    .await?;
                Err(RunError::Spawn(error).into())
            }
        }
    }

    /// Saves the manifest, and says whether it could.
    async fn save(&self, manifest: &Manifest) -> bool {
        let saved = self.artifacts.save_manifest(manifest).await;
        if let Err(error) = &saved {
            warn!(run = %manifest.run, %error, "cannot save the manifest");
        }
        saved.is_ok()
    }

    /// Saves the manifest, unless the run is stopped meanwhile: a store that does not answer must
    /// not hold back the end of its engine.
    async fn save_until(&self, stop: &CancellationToken, manifest: &Manifest) {
        tokio::select! {
            () = stop.cancelled() => {}
            _ = self.save(manifest) => {}
        }
    }

    /// Stores the files of the run's session, whole, in place of what was recorded of it while
    /// the engine ran; nothing else of the engine's state is kept. Returns whether the store is
    /// left with none of them, or cannot say.
    async fn lost_session(&self, manifest: &Manifest, engine_state: &Path) -> bool {
        let Some(session) = &manifest.session else {
            return false;
        };
        let run = &manifest.run;
        let saved = async {
            let files = session::files(&self.engine, engine_state, session).await?;
            if files.is_empty() {
                return Ok(0);
            }
            insist(run, || self.artifacts.save_state(run, engine_state, &files)).await
        };
        match saved.await {
            Ok(0) => debug!(%run, session = %session.0, "the engine left no file of the session"),
            Ok(_) => return false,
            Err(error) => warn!(%run, %error, "cannot save the run's session"),
        }
        !self.artifacts.state_files(run).await.is_ok_and(|kept| {
            kept.iter()
                .any(|file| self.engine.holds_session(file, session))
        })
    }

    /// Whether `run` is stopped for its session to be resumed elsewhere.
    fn interrupted(&self, run: &RunId) -> bool {
        self.stopping.load(Ordering::SeqCst)
            || self
                .lock_active()
                .get(run)
                .is_some_and(|active| active.interrupted)
    }

    /// Follows the engine until it ends or is stopped, then records how the run ended.
    async fn watch(
        self: Arc<Self>,
        spec: RunSpec,
        launched: Launched<H::Place>,
        stop: CancellationToken,
        done: watch::Sender<bool>,
    ) {
        let Launched {
            mut output,
            place,
            mut manifest,
            run_dir,
        } = launched;
        let mut ending = None;
        let mut unreadable = None;
        let mut metered = Metered::default();
        let mut reader = self.engine.reader(spec.role);
        let mut recorder =
            Recorder::new(spec.run.clone(), run_dir.join(ENGINE), spec.resume.clone());
        let mut recording = tokio::time::interval(session::RECORD_EVERY);
        recording.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let stop = loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => break Some(Stop::Cancelled),
                used = self.gateway.used(&spec.run, metered) => {
                    metered = used;
                    debug!(run = %spec.run, tokens = metered.usage.tokens.0, cost = ?metered.usage.cost, "usage so far");
                    manifest.usage = metered.usage;
                    self.save_until(&stop, &manifest).await;
                    if ending.is_none() && metered.spent {
                        break Some(Stop::BudgetSpent);
                    }
                }
                _ = recording.tick() => {
                    let session = manifest.session.as_ref();
                    tokio::select! {
                        () = stop.cancelled() => {}
                        () = recorder.record(&self.engine, &self.artifacts, session) => {}
                    }
                    // From here, not from when it was due: a slow store would leave the engine's
                    // output unread.
                    recording.reset();
                }
                // Only the read may be dropped by another branch: a line already read would be
                // lost with anything awaited after it here.
                line = output.process.next_line() => match line {
                    Ok(Some(line)) => {
                        output.log.keep(&line).await;
                        match reader.read_line(&line) {
                            Ok(Some(event)) => {
                                let end = self.follow(&mut manifest, event, &stop).await;
                                ending = end.or(ending);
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
        let mut left_session = None;
        let end = if let Some(stop) = stop {
            let grace = self.shared.config.stop_grace;
            left_session = stop_engine(output.process, grace, &mut output.log, &mut reader).await;
            match stop {
                Stop::BudgetSpent => {
                    info!(run = %spec.run, budget = ?spec.budget, "the run spent its budget, stopping it");
                    Some(RunEnd::BudgetSpent)
                }
                Stop::Cancelled => (!self.interrupted(&spec.run)).then_some(RunEnd::Cancelled),
            }
        } else {
            let (status, stderr) = output.process.wait().await;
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
                self.with_bundle(&spec, &mut manifest, &place, &run_dir, end)
                    .await,
            )
        };
        place.close().await;
        // Once closed: a container's state reaches the run's directory then.
        if let Some(session) = left_session
            && self.keeps_session(&run_dir.join(ENGINE), &session).await
        {
            manifest.session = Some(session);
        }
        self.settle(&spec, manifest, metered, end, &run_dir.join(ENGINE))
            .await;
        remove_dir(run_dir).await;
        self.unregister(&spec.run, &done);
    }

    /// Closes the run's access to its model, and records its session, how it ended and all it used,
    /// `known` when the gateway cannot say. The run has no end when fournil stopped it.
    async fn settle(
        &self,
        spec: &RunSpec,
        mut manifest: Manifest,
        known: Metered,
        end: Option<RunEnd>,
        engine_state: &Path,
    ) {
        let closed = self.close_gateway(&spec.run).await;
        let metered = closed.unwrap_or(known);
        manifest.usage = metered.usage;
        // Before the manifest says the run ended: the next run may resume the session at once.
        if self.lost_session(&manifest, engine_state).await {
            // No run could resume it, and the ticket would wait for one forever.
            manifest.session.clone_from(&spec.resume);
        }
        let end = end.map(|end| charged(end, metered));
        if let Some(end) = end {
            info!(run = %spec.run, ticket = %spec.ticket, ?end, tokens = manifest.usage.tokens.0, cost = ?manifest.usage.cost, "run ended");
            manifest.end = Some(end);
            manifest.ended_at = Some(jiff::Timestamp::now());
        } else {
            info!(run = %spec.run, "run interrupted");
        }
        let saved = insist(&spec.run, || self.artifacts.save_manifest(&manifest)).await;
        if let Err(error) = &saved {
            warn!(run = %spec.run, %error, "cannot save the manifest");
        }
        // A lease left there tells the scheduler what the run used, for want of a manifest that
        // does.
        if saved.is_ok() && closed.is_some() {
            self.forget_lease(&spec.run).await;
        }
    }

    async fn forget_lease(&self, run: &RunId) {
        if let Err(error) = self.gateway.forget(run).await {
            warn!(%run, %error, "cannot delete the run's closed lease, left to the scheduler");
        }
    }

    /// What the gateway counted for `run` once it closed its access, or `None` when it cannot:
    /// a transient failure is tried again, since the run's token stays good until it closes.
    async fn close_gateway(&self, run: &RunId) -> Option<Metered> {
        let mut retries = CLOSE_RETRIES.iter();
        loop {
            match self.gateway.close(run).await {
                Ok(metered) => return Some(metered),
                Err(PortError::Transient(error)) if let Some(delay) = retries.next() => {
                    warn!(%run, %error, "cannot close the run's access to its model yet, trying again");
                    tokio::time::sleep(*delay).await;
                }
                Err(error) => {
                    warn!(%run, %error, "cannot close the run's access to its model, left to the scheduler");
                    return None;
                }
            }
        }
    }

    /// Applies one engine event to the manifest; returns how the run ends once the engine
    /// says so.
    async fn follow(
        &self,
        manifest: &mut Manifest,
        event: EngineEvent,
        stop: &CancellationToken,
    ) -> Option<RunEnd> {
        match event {
            EngineEvent::SessionStarted { session } => {
                debug!(run = %manifest.run, session = %session.0, "session started");
                manifest.session = Some(session);
                self.save_until(stop, manifest).await;
                None
            }
            EngineEvent::Activity { summary } => {
                debug!(run = %manifest.run, %summary, "engine activity");
                None
            }
            EngineEvent::Finished { outcome, session } => {
                manifest.session = Some(session);
                Some(RunEnd::Finished { outcome })
            }
            EngineEvent::Stopped { reason, session } => {
                if session.is_some() {
                    manifest.session = session;
                }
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
        place: &H::Place,
        run_dir: &Path,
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
        let path = run_dir.join(BUNDLE);
        let bundled = match place
            .bundle(&self.shared.git, &spec.ticket.branch(), base, &path)
            .await
        {
            Ok(tip) => insist(&spec.run, || self.artifacts.save_bundle(&spec.run, &path))
                .await
                .map(|()| tip)
                .map_err(|e| e.to_string()),
            Err(BundleError::NothingCommitted) => {
                Err("the agent ended with done but committed nothing".to_owned())
            }
            Err(BundleError::NotOnBase(base)) => {
                Err(format!("the agent's commits are not on top of {base}"))
            }
            Err(BundleError::Failed(reason)) => Err(reason),
        };
        match bundled {
            Ok(tip) => {
                debug!(run = %spec.run, %tip, "bundle saved");
                manifest.bundle = Some(Bundle {
                    base: base.clone(),
                    tip,
                });
                end
            }
            Err(reason) => RunEnd::Crashed { reason },
        }
    }
}

impl<E, A, G, H> Runner for HostRunner<E, A, G, H>
where
    E: Engine + 'static,
    A: ArtifactStore + 'static,
    G: ModelGateway + 'static,
    H: Host,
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
                // An engine that got to call its model leaves its lease to the scheduler, which
                // records what it used.
                let closed = inner.close_gateway(&spec.run).await;
                if closed.is_some_and(|metered| metered.usage == domain::budget::Usage::default()) {
                    inner.forget_lease(&spec.run).await;
                }
                remove_dir(run_dir).await;
                inner.unregister(&spec.run, &done);
                Err(error)
            }
        }
    }

    async fn ended(&self, run: &RunId) {
        let done = self.inner.lock_active().get(run).map(|a| a.done.clone());
        if let Some(mut done) = done {
            // An error is the run's task gone, which ends it all the same.
            let _ = done.wait_for(|done| *done).await;
        }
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

    async fn interrupt(&self, run: &RunId) {
        let stop = self.inner.lock_active().get_mut(run).map(|active| {
            active.interrupted = true;
            active.stop.clone()
        });
        if let Some(stop) = stop {
            stop.cancel();
            self.ended(run).await;
        }
    }

    async fn unfollowed(&self) -> PortResult<Vec<RunId>> {
        let mut runs = self.inner.host.places().await?;
        let active = self.inner.lock_active();
        runs.retain(|run| !active.contains_key(run));
        Ok(runs)
    }

    async fn discard(&self, run: &RunId) -> PortResult<()> {
        self.inner.host.discard(run).await
    }

    async fn keep_mirrors(&self, attached: &BTreeSet<(Uuid, RepoRef)>) -> PortResult<()> {
        self.inner.shared.keep_only(attached).await
    }

    async fn shutdown(&self) {
        self.inner.stopping.store(true, Ordering::SeqCst);
        for active in self.inner.lock_active().values() {
            active.stop.cancel();
        }
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
        info!("runner stopped");
    }
}

/// The first manifest of the run of `spec`, as it starts.
fn manifest(spec: &RunSpec) -> Manifest {
    Manifest {
        run: spec.run.clone(),
        ticket: spec.ticket.clone(),
        role: spec.role,
        charge: Some(spec.charge.clone()),
        model: spec.model.id.clone(),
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
        broker_projects: spec.broker_projects.clone(),
        reviewed: match &spec.input {
            RunInput::Review { head, .. } => Some(head.clone()),
            RunInput::Ticket(_) | RunInput::FollowUp(_) | RunInput::Restart { .. } => None,
        },
    }
}

/// The manifest of a run whose engine never started, because of `end`.
fn never_started(manifest: Manifest, end: RunEnd) -> Manifest {
    Manifest {
        end: Some(end),
        ended_at: Some(jiff::Timestamp::now()),
        ..manifest
    }
}

/// Why the runner stopped an engine before it ended.
enum Stop {
    Cancelled,
    /// The gateway counts that nothing is left for the run to spend.
    BudgetSpent,
}

/// How a run that used `metered` ended: one the gateway refused once nothing was left for it to
/// spend, which its engine reports as a failed call, spent its budget.
fn charged(end: RunEnd, metered: Metered) -> RunEnd {
    match end {
        RunEnd::Crashed { .. } if metered.spent => RunEnd::BudgetSpent,
        end => end,
    }
}

#[cfg(test)]
mod tests;
