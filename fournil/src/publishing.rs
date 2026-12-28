//! The publisher's own loop: it does what the scheduler files in the queue, a few tickets at a
//! time, and erases its clones of the repositories no workspace holds.

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::fs::{File, TryLockError};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use domain::command::{Command, Report};
use domain::config::{Component, OperatorConfig};
use domain::event::Cause;
use domain::ports::PortResult;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, Repositories};
use domain::repo::RepoRef;
use domain::ticket::TicketId;
use futures_util::FutureExt as _;
use store_postgres::accounts::StoreError;
use store_postgres::commands::{Claim, Commands};
use store_postgres::workspaces::Workspaces;
use store_postgres::{Database, DatabaseError};
use tokio::task::{self, JoinSet};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::forges::{Forges, ForgesError};

/// How many commands one publisher works on at once, each holding a connection to the database.
const AT_ONCE: usize = 4;

/// From how many of them on a repository gets no other command that uses its clone, which does one
/// at a time: a remote that hangs leaves room for the others.
const PER_REPOSITORY: usize = 2;

/// How long a command may take: past it, it fails, and the scheduler files it again.
const LIMIT: Duration = Duration::from_mins(10);

/// How long to wait before asking the queue again after it failed.
const RETRY: Duration = Duration::from_secs(5);

/// How often it looks for clones to erase.
const SWEEP: Duration = Duration::from_mins(1);

#[derive(Debug, thiserror::Error)]
pub enum PublishingError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    Forges(#[from] ForgesError),
    #[error("another publisher keeps its clones in {0}: give each a `state_dir` of its own")]
    Shared(PathBuf),
    #[error("cannot lock the publisher's clones in {path}")]
    Lock {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot listen to the publisher's queue")]
    Queue(#[source] StoreError),
}

/// `fournil publisher`: the publisher alone, until `shutdown`.
///
/// # Errors
///
/// A database it cannot reach, a forge credential it cannot read, or clones another publisher
/// uses.
pub async fn publisher(
    config: &OperatorConfig,
    shutdown: CancellationToken,
) -> Result<(), PublishingError> {
    let database = Database::connect(&config.database, Component::Publisher).await?;
    let forges = Forges::from_config(config)?;
    serve(&database, forges, &config.state_dir, &shutdown).await
}

/// Works through the queue of `database` until `shutdown`, then ends the commands under way.
///
/// # Errors
///
/// Clones another publisher uses, or a queue it cannot listen to.
pub async fn serve(
    database: &Database,
    forges: Forges,
    state_dir: &Path,
    shutdown: &CancellationToken,
) -> Result<(), PublishingError> {
    let _own = lock(&state_dir.join("publisher"))?;
    let publisher = Arc::new(publisher::Publisher::new(
        forges,
        database.artifacts(),
        database.event_log(),
        state_dir,
    ));
    info!(state_dir = %state_dir.display(), at_once = AT_ONCE, "publishing");
    let commands = database.commands();
    let workspaces = database.workspaces();
    let (worked, ()) = tokio::join!(
        work(&commands, &publisher, shutdown),
        sweep(&workspaces, &*publisher, shutdown),
    );
    worked.map_err(PublishingError::Queue)
}

/// Holds the clones for this process alone: its locks are in memory, and two processes in one
/// clone would push each other's commits.
fn lock(clones: &Path) -> Result<File, PublishingError> {
    let failed = |source| PublishingError::Lock {
        path: clones.to_owned(),
        source,
    };
    std::fs::create_dir_all(clones).map_err(failed)?;
    let file = File::create(clones.join(".lock")).map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(PublishingError::Shared(clones.to_owned())),
        Err(TryLockError::Error(source)) => Err(failed(source)),
    }
}

/// What does the commands, and keeps the clones it does them in.
#[cfg_attr(test, mockall::automock)]
pub trait Publishes: Send + Sync + 'static {
    fn execute(
        &self,
        ticket: &TicketId,
        command: &Command,
        cause: &Cause,
    ) -> impl Future<Output = PortResult<Report>> + Send;

    /// Erases the clone of each repository out of `held`.
    fn keep_only(&self, held: &BTreeSet<(String, String)>) -> impl Future<Output = ()> + Send;
}

impl<F, A, E> Publishes for publisher::Publisher<F, A, E>
where
    F: ChangeRequests + Repositories + 'static,
    A: ArtifactStore + 'static,
    E: EventLog + 'static,
{
    async fn execute(
        &self,
        ticket: &TicketId,
        command: &Command,
        cause: &Cause,
    ) -> PortResult<Report> {
        self.execute(ticket, command, cause).await
    }

    async fn keep_only(&self, held: &BTreeSet<(String, String)>) {
        let cloned = match self.cloned().await {
            Ok(cloned) => cloned,
            Err(error) => {
                warn!(%error, "cannot list the publisher's clones");
                return;
            }
        };
        for repo in cloned {
            // A group that took the place of a project holds other clones under its own path.
            let within = format!("{}/", repo.path);
            if held.iter().any(|(forge, path)| {
                *forge == repo.forge.0 && (*path == repo.path || path.starts_with(&within))
            }) {
                continue;
            }
            match self.forget_repository(&repo).await {
                Ok(()) => info!(%repo, "no workspace holds the repository, its clone is erased"),
                Err(error) => {
                    warn!(%repo, %error, "cannot erase the clone, trying again in {SWEEP:?}");
                }
            }
        }
    }
}

async fn work(
    commands: &Commands,
    publisher: &Arc<impl Publishes>,
    shutdown: &CancellationToken,
) -> Result<(), StoreError> {
    let mut filed = commands.filed().await?;
    let mut under_way = JoinSet::new();
    let mut repositories: HashMap<task::Id, RepoRef> = HashMap::new();
    while !shutdown.is_cancelled() {
        if under_way.len() < AT_ONCE {
            let busy: Vec<_> = repositories
                .values()
                .filter(|repo| {
                    repositories.values().filter(|r| r == repo).count() >= PER_REPOSITORY
                })
                .cloned()
                .collect();
            match commands.claim(&busy).await {
                Ok(Some(claim)) => {
                    let repo = claim.ticket.repo.clone();
                    let task = under_way.spawn(execute(claim, Arc::clone(publisher)));
                    repositories.insert(task.id(), repo);
                    continue;
                }
                Ok(None) => {}
                Err(error) => {
                    warn!(%error, "cannot read the publisher's queue, trying again in {RETRY:?}");
                    pause(shutdown).await;
                    continue;
                }
            }
        }
        let full = under_way.len() >= AT_ONCE;
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            // The end of a command frees the next one of its ticket.
            Some(ended) = under_way.join_next_with_id() => {
                let id = match ended {
                    Ok((id, ())) => id,
                    Err(error) => {
                        warn!(%error, "a command's claim panicked, the command is done again");
                        pause(shutdown).await;
                        error.id()
                    }
                };
                repositories.remove(&id);
            }
            _ = filed.wait(), if !full => {}
        }
    }
    if !under_way.is_empty() {
        info!(
            commands = under_way.len(),
            "ending the publisher's commands under way"
        );
    }
    while under_way.join_next().await.is_some() {}
    Ok(())
}

async fn pause(shutdown: &CancellationToken) {
    tokio::select! {
        () = shutdown.cancelled() => {}
        () = tokio::time::sleep(RETRY) => {}
    }
}

async fn execute(mut claim: Claim, publisher: Arc<impl Publishes>) {
    let ticket = claim.ticket.clone();
    let command = claim.command.clone();
    let cause = claim.cause.clone();
    let key = command.key();
    debug!(%ticket, key, "command started");
    let work = tokio::time::timeout(
        LIMIT,
        AssertUnwindSafe(publisher.execute(&ticket, &command, &cause)).catch_unwind(),
    );
    let Some(ended) = claim.hold(work).await else {
        return;
    };
    let outcome = match ended {
        Ok(Ok(Ok(report))) => {
            debug!(%ticket, key, "command done");
            Ok(report)
        }
        Ok(Ok(Err(error))) => Err(chain(&error)),
        // Left in the queue, it would panic again for ever.
        Ok(Err(_)) => Err("it panicked".to_owned()),
        Err(_) => Err(format!("it took more than {LIMIT:?}")),
    };
    if let Err(error) = &outcome {
        warn!(%ticket, key, error, "the command failed");
    }
    if let Err(error) = claim.finish(outcome).await {
        warn!(%ticket, key, %error, "cannot store what the command gave, it is done again");
    }
}

/// `error` with its causes, which do not go through the queue otherwise.
fn chain(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.ends_with(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

async fn sweep(workspaces: &Workspaces, publisher: &impl Publishes, shutdown: &CancellationToken) {
    while !shutdown.is_cancelled() {
        match workspaces.held().await {
            Ok(held) => publisher.keep_only(&held).await,
            Err(error) => warn!(%error, "cannot read the repositories the workspaces hold"),
        }
        tokio::select! {
            () = shutdown.cancelled() => {}
            () = tokio::time::sleep(SWEEP) => {}
        }
    }
}
