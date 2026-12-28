//! The only component that writes code to the forge: it publishes what the agents wrote, posts
//! the reviewer's verdict, keeps pull requests rebased and enables auto-merge.

mod git;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use domain::command::{Changes, Command, Publication, Report, UnderReview, Update};
use domain::event::{
    AutoMergeDisabled, AutoMergeEnabled, BranchPushed, Cause, CiRestarted, EventKind, NewEvent,
    PullRequestOpened, Source, VerdictPosted, verdict_name,
};
use domain::outcome::{AuthorOutcome, Outcome, Verdict};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{
    ChangeRequests, Holders, PullRequestDraft, PullRequestId, PullRequestState, Repositories,
};
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::{Bundle, CommitId, GitRemote, Manifest, RunEnd, RunId};
use domain::ticket::TicketId;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::git::{Clone, Rebased};

#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("run {0} did not end with `done` and a bundle")]
    NotDone(RunId),
    #[error("the bundle of run {0} does not hold the commits its manifest names")]
    BundleMismatch(RunId),
    #[error("the artifact store has no run {0}")]
    NoRun(RunId),
    #[error("the workspace that asked no longer manages {0}")]
    NotManaged(RepoRef),
    #[error("the workspace of run {0} no longer manages its repository")]
    OtherWorkspace(RunId),
    #[error("{repo} has no branch `{branch}`")]
    NoBranch { repo: RepoRef, branch: String },
}

impl From<PublishError> for PortError {
    fn from(error: PublishError) -> Self {
        Self::Other(Box::new(error))
    }
}

/// The publisher's clones, in `<state_dir>/publisher/<workspace>`: one per repository of each
/// workspace, behind its own lock. Two tickets of one repository never move its checkout at the
/// same time, and no workspace reads what the credentials of another fetched.
#[derive(Debug, Clone)]
pub struct Clones {
    root: PathBuf,
    locks: Arc<Mutex<Locks>>,
}

/// The longest part of a repository's path in one file name, which most systems cap at 255 bytes.
const MAX_NAME: usize = 200;

type Locks = HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>;

impl Clones {
    #[must_use]
    pub fn new(state_dir: &Path) -> Self {
        Self {
            root: state_dir.join("publisher"),
            locks: Arc::default(),
        }
    }

    /// One directory name for the whole path, whose `%` no repository's name holds: a repository
    /// under a group that took the place of another has no clone inside that other's. A path too
    /// long for a file name goes on under a directory ending in `%`, as no path does, and its last part
    /// starts with one: it could be `..` otherwise.
    fn of(&self, workspace: Uuid, repo: &RepoRef) -> PathBuf {
        let mut dir = self
            .root
            .join(workspace.to_string())
            .join(repo.forge.directory());
        let path = repo.path.replace('/', "%");
        if path.len() <= MAX_NAME {
            return dir.join(path);
        }
        let mut rest = path.as_str();
        while rest.len() > MAX_NAME {
            let (start, end) = rest.split_at(rest.floor_char_boundary(MAX_NAME));
            dir.push(format!("{start}%"));
            rest = end;
        }
        dir.join(format!("%{rest}"))
    }

    async fn lock(&self, clone: &Path) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(locks.entry(clone.to_owned()).or_default())
        };
        lock.lock_owned().await
    }

    /// Erases every clone but those of `managed`, each once the command that uses it is over. One
    /// that cannot be erased is left for the next time.
    ///
    /// # Errors
    ///
    /// A directory that cannot be read.
    pub async fn keep_only(&self, managed: &BTreeSet<(Uuid, RepoRef)>) -> std::io::Result<()> {
        let kept: Vec<_> = managed
            .iter()
            .map(|(workspace, repo)| self.of(*workspace, repo))
            .collect();
        for clone in self.present().await? {
            if kept.contains(&clone) {
                continue;
            }
            let _turn = self.lock(&clone).await;
            match tokio::fs::remove_dir_all(&clone).await {
                Ok(()) => {
                    info!(clone = %clone.display(), "its workspace no longer manages the repository, the clone is erased");
                }
                Err(error) => warn!(clone = %clone.display(), %error, "cannot erase the clone"),
            }
        }
        Ok(())
    }

    async fn present(&self) -> std::io::Result<Vec<PathBuf>> {
        let mut clones = Vec::new();
        let mut directories = vec![self.root.clone()];
        while let Some(directory) = directories.pop() {
            if directory.join(".git").is_dir() {
                clones.push(directory);
                continue;
            }
            let mut entries = match tokio::fs::read_dir(&directory).await {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                entries => entries?,
            };
            while let Some(entry) = entries.next_entry().await? {
                if entry.file_type().await?.is_dir() {
                    directories.push(entry.path());
                }
            }
        }
        Ok(clones)
    }
}

/// Does commands through one forge, whose routes must not change while it does.
pub struct Publisher<F, A, E> {
    forge: F,
    artifacts: A,
    events: E,
    clones: Clones,
}

fn event(cause: &Cause, kind: impl Into<EventKind>) -> NewEvent {
    NewEvent::new(Source::Publisher, jiff::Timestamp::now(), cause, kind)
}

/// The publisher's clone of a repository, its default branch freshly fetched.
struct Fetched {
    clone: Clone,
    remote: GitRemote,
    head: CommitId,
}

impl<F, A, E> Publisher<F, A, E>
where
    F: ChangeRequests + Repositories + Holders,
    A: ArtifactStore,
    E: EventLog,
{
    pub fn new(forge: F, artifacts: A, events: E, clones: Clones) -> Self {
        Self {
            forge,
            artifacts,
            events,
            clones,
        }
    }

    /// Does the `command` that `workspace` asked for `ticket`.
    ///
    /// # Errors
    ///
    /// [`PublishError::NotManaged`] once the workspace no longer manages the repository, and those
    /// of the command.
    pub async fn execute(
        &self,
        workspace: Uuid,
        ticket: &TicketId,
        command: &Command,
        cause: &Cause,
    ) -> PortResult<Report> {
        if self.forge.holder(&ticket.repo)? != workspace {
            return Err(PublishError::NotManaged(ticket.repo.clone()).into());
        }
        Ok(match command {
            Command::Publish { run, title } => {
                let manifest = self
                    .artifacts
                    .manifest(run)
                    .await?
                    .filter(|manifest| manifest.ticket == *ticket)
                    .ok_or_else(|| PublishError::NoRun(run.clone()))?;
                Report::Published(self.publish(ticket, title, &manifest, cause).await?)
            }
            Command::Update { pull_request, .. } => {
                Report::Updated(self.update(ticket, pull_request, cause).await?)
            }
            Command::Changes { .. } => Report::Measured(self.changes(ticket).await?),
            Command::Review { .. } => Report::Read(self.under_review(ticket).await?),
            Command::PostVerdict {
                pull_request,
                run,
                verdict,
            } => {
                self.post_verdict(ticket, pull_request, run, verdict, cause)
                    .await?;
                Report::Done
            }
            Command::EnableAutoMerge { pull_request, head } => {
                self.enable_auto_merge(ticket, pull_request, head, cause)
                    .await?;
                Report::Done
            }
            Command::DisableAutoMerge { pull_request } => {
                self.disable_auto_merge(ticket, pull_request, cause).await?;
                Report::Done
            }
            Command::RerunCi { pull_request, .. } => {
                self.rerun_ci(ticket, pull_request, cause).await?;
                Report::Done
            }
        })
    }

    /// Records what the forge already did. A log that cannot take the event does not make it
    /// fail: the caller would do it again, or find it done and miss that a rebased branch
    /// needs its CI and its review again.
    async fn record(&self, event: NewEvent) {
        if let Err(error) = self.events.append(&event).await {
            warn!(event_type = event.kind.type_name(), subject = event.kind.subject(), %error, "cannot append to the event log");
        }
    }

    async fn fetch_default(&self, clone: &Path, repo: &RepoRef) -> PortResult<Fetched> {
        let info = self.forge.repository(repo).await?;
        let remote = self.forge.remote(repo).await?;
        let clone = Clone::open(clone).await?;
        let head = clone
            .fetch_branch(&remote, &info.default_branch)
            .await?
            .ok_or_else(|| PublishError::NoBranch {
                repo: repo.clone(),
                branch: info.default_branch.clone(),
            })?;
        debug!(%repo, branch = info.default_branch, %head, "default branch fetched");
        Ok(Fetched {
            clone,
            remote,
            head,
        })
    }

    /// Copies the run's bundle out of the artifact store and fetches its `branch`, checked
    /// against the commits the run recorded.
    async fn fetch_run(
        &self,
        fetched: &Fetched,
        run: &RunId,
        branch: &str,
        bundle: &Bundle,
    ) -> PortResult<CommitId> {
        let dir = self.clones.root.join("bundles");
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| PortError::Other(Box::new(e)))?;
        let path = dir.join(format!("{run}.bundle"));
        self.artifacts.fetch_bundle(run, &path).await?;
        let tip = fetched
            .clone
            .fetch_bundle(&path, branch, &format!("refs/fournil/runs/{run}"))
            .await;
        tokio::fs::remove_file(&path).await.ok();
        let tip = tip?;
        let base_below_tip =
            tip != bundle.base && fetched.clone.is_ancestor(&bundle.base, &tip).await?;
        if tip != bundle.tip || !base_below_tip {
            return Err(PublishError::BundleMismatch(run.clone()).into());
        }
        debug!(%run, %tip, base = %bundle.base, "bundle fetched");
        Ok(tip)
    }

    async fn push(
        &self,
        fetched: &Fetched,
        commit: &CommitId,
        replaced: Option<&CommitId>,
        ticket: &TicketId,
        run: Option<&RunId>,
        cause: &Cause,
    ) -> PortResult<()> {
        let branch = ticket.branch();
        fetched
            .clone
            .push(&fetched.remote, commit, &branch, replaced)
            .await?;
        info!(branch, %commit, "branch pushed");
        self.record(event(
            cause,
            BranchPushed {
                ticket: ticket.into(),
                run_id: run.map(|r| r.0.clone()),
                branch,
                tip: commit.0.clone(),
            },
        ))
        .await;
        Ok(())
    }

    /// Publishes an author run that ended with `done`: its commits rebased on the default
    /// branch, pushed to `fournil/<issue>`, and the pull request opened or updated. Publishing
    /// the same run again gives the same branch.
    ///
    /// # Errors
    ///
    /// [`PublishError::NotDone`] for a run with no bundle, [`PublishError::OtherWorkspace`] once
    /// another workspace manages the repository, [`PublishError::BundleMismatch`]
    /// for a bundle that does not hold the commits of the manifest, and the forge's errors.
    pub async fn publish(
        &self,
        ticket: &TicketId,
        title: &str,
        manifest: &Manifest,
        cause: &Cause,
    ) -> PortResult<Publication> {
        let run = &manifest.run;
        let (Some(bundle), Some(RunEnd::Finished { outcome })) = (&manifest.bundle, &manifest.end)
        else {
            return Err(PublishError::NotDone(run.clone()).into());
        };
        let Outcome::Author(AuthorOutcome::Done { summary }) = outcome else {
            return Err(PublishError::NotDone(run.clone()).into());
        };
        let workspace = self.forge.holder(&ticket.repo)?;
        // Only its own workspace publishes a run, even once another attached the repository.
        if manifest
            .charge
            .as_ref()
            .is_some_and(|c| c.workspace != workspace)
        {
            return Err(PublishError::OtherWorkspace(run.clone()).into());
        }
        let clone = self.clones.of(workspace, &ticket.repo);
        let _guard = self.clones.lock(&clone).await;
        let fetched = self.fetch_default(&clone, &ticket.repo).await?;
        let replaced = fetched
            .clone
            .fetch_branch(&fetched.remote, &ticket.branch())
            .await?;
        let tip = self
            .fetch_run(&fetched, run, &ticket.branch(), bundle)
            .await?;
        let commit = if fetched.clone.is_ancestor(&fetched.head, &tip).await? {
            tip
        } else {
            match fetched
                .clone
                .rebase(&bundle.base, &fetched.head, &tip)
                .await?
            {
                Rebased::Clean(commit) => commit,
                Rebased::Conflict(files) => {
                    info!(%ticket, ?files, "rebase conflict");
                    return Ok(Publication::Conflict { files });
                }
            }
        };
        let open = self
            .forge
            .pull_request(ticket)
            .await?
            .filter(|p| p.state == PullRequestState::Open);
        if let Some(open) = open {
            self.disable_auto_merge(ticket, &open.id, cause).await?;
        }
        self.push(
            &fetched,
            &commit,
            replaced.as_ref(),
            ticket,
            Some(run),
            cause,
        )
        .await?;
        let draft = PullRequestDraft {
            title: title.to_owned(),
            body: format!("{}\n\nCloses #{}", summary.trim(), ticket.issue),
        };
        let pull_request = self.forge.open_pull_request(ticket, &draft).await?;
        info!(%ticket, url = pull_request.url, "pull request opened");
        self.record(event(
            cause,
            PullRequestOpened {
                ticket: ticket.into(),
                run_id: run.0.clone(),
                pull_request: pull_request.id.number,
                url: pull_request.url.clone(),
            },
        ))
        .await;
        Ok(Publication::Opened(pull_request))
    }

    async fn fetch_ticket(
        &self,
        clone: &Path,
        ticket: &TicketId,
    ) -> PortResult<(Fetched, CommitId)> {
        let fetched = self.fetch_default(clone, &ticket.repo).await?;
        let tip = fetched
            .clone
            .fetch_branch(&fetched.remote, &ticket.branch())
            .await?
            .ok_or_else(|| PublishError::NoBranch {
                repo: ticket.repo.clone(),
                branch: ticket.branch(),
            })?;
        Ok((fetched, tip))
    }

    /// Rebases the ticket's branch when it no longer holds the head of the default branch,
    /// which a forge requiring up-to-date branches needs to merge it.
    ///
    /// # Errors
    ///
    /// The forge's, and [`PublishError::NoBranch`] when the ticket's branch is gone.
    pub async fn update(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> PortResult<Update> {
        let clone = self
            .clones
            .of(self.forge.holder(&ticket.repo)?, &ticket.repo);
        let _guard = self.clones.lock(&clone).await;
        let (fetched, tip) = self.fetch_ticket(&clone, ticket).await?;
        if fetched.clone.is_ancestor(&fetched.head, &tip).await? {
            debug!(%ticket, pull_request = pull_request.number, "up to date");
            return Ok(Update::UpToDate { head: tip });
        }
        let upstream = fetched.clone.merge_base(&tip, &fetched.head).await?;
        match fetched.clone.rebase(&upstream, &fetched.head, &tip).await? {
            Rebased::Clean(commit) => {
                self.disable_auto_merge(ticket, pull_request, cause).await?;
                self.push(&fetched, &commit, Some(&tip), ticket, None, cause)
                    .await?;
                Ok(Update::Rebased)
            }
            Rebased::Conflict(files) => {
                info!(%ticket, ?files, "rebase conflict");
                Ok(Update::Conflict { files })
            }
        }
    }

    /// What the ticket's pull request changes: the input of the gates.
    ///
    /// # Errors
    ///
    /// The forge's, and [`PublishError::NoBranch`] when the ticket's branch is gone.
    pub async fn changes(&self, ticket: &TicketId) -> PortResult<Changes> {
        let clone = self
            .clones
            .of(self.forge.holder(&ticket.repo)?, &ticket.repo);
        let _guard = self.clones.lock(&clone).await;
        let (fetched, tip) = self.fetch_ticket(&clone, ticket).await?;
        let from = fetched.clone.merge_base(&tip, &fetched.head).await?;
        let files = fetched.clone.changed_files(&from, &tip).await?;
        Ok(Changes { head: tip, files })
    }

    /// The diff of the ticket's pull request: the input of the reviewer.
    ///
    /// # Errors
    ///
    /// The forge's, and [`PublishError::NoBranch`] when the ticket's branch is gone.
    pub async fn under_review(&self, ticket: &TicketId) -> PortResult<UnderReview> {
        let clone = self
            .clones
            .of(self.forge.holder(&ticket.repo)?, &ticket.repo);
        let _guard = self.clones.lock(&clone).await;
        let (fetched, tip) = self.fetch_ticket(&clone, ticket).await?;
        let from = fetched.clone.merge_base(&tip, &fetched.head).await?;
        let diff = fetched.clone.diff(&from, &tip).await?;
        Ok(UnderReview { head: tip, diff })
    }

    /// Posts the verdict of the review run `run` on the pull request, as a comment and never
    /// as an approval.
    ///
    /// # Errors
    ///
    /// The forge's.
    pub async fn post_verdict(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        run: &RunId,
        verdict: &Verdict,
        cause: &Cause,
    ) -> PortResult<()> {
        self.forge.post_verdict(pull_request, run, verdict).await?;
        self.record(event(
            cause,
            VerdictPosted {
                ticket: ticket.into(),
                pull_request: pull_request.number,
                verdict: verdict_name(verdict).to_owned(),
            },
        ))
        .await;
        Ok(())
    }

    /// Enables the forge's native auto-merge on `head`, once the scheduler found every gate
    /// passing.
    ///
    /// # Errors
    ///
    /// The forge's, a pull request at another commit than `head` included.
    pub async fn enable_auto_merge(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        head: &CommitId,
        cause: &Cause,
    ) -> PortResult<()> {
        self.forge.enable_auto_merge(pull_request, head).await?;
        self.record(event(
            cause,
            AutoMergeEnabled {
                ticket: ticket.into(),
                pull_request: pull_request.number,
            },
        ))
        .await;
        Ok(())
    }

    /// Turns the forge's native auto-merge off, recording it only when it was on.
    ///
    /// # Errors
    ///
    /// The forge's.
    pub async fn disable_auto_merge(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> PortResult<()> {
        if self.forge.disable_auto_merge(pull_request).await? {
            self.record(event(
                cause,
                AutoMergeDisabled {
                    ticket: ticket.into(),
                    pull_request: pull_request.number,
                },
            ))
            .await;
        }
        Ok(())
    }

    /// Runs the CI again as it is, after the author found the failure was not the change's.
    ///
    /// # Errors
    ///
    /// The forge's.
    pub async fn rerun_ci(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> PortResult<()> {
        self.forge.rerun_ci(pull_request).await?;
        self.record(event(
            cause,
            CiRestarted {
                ticket: ticket.into(),
                pull_request: pull_request.number,
            },
        ))
        .await;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod testing;

#[cfg(test)]
mod tests;
