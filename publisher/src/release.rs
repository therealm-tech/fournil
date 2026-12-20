//! The release circuit: a closed milestone becomes a release run, then a release pull request
//! carrying the commit and the note, which a person merges, then a tag on its merge commit and
//! a forge release.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use domain::config::{AutoRelease, RepositoryConfig};
use domain::event::{
    Cause, MilestoneClosed, MilestoneStuck, ReleaseNoteSource, ReleasePublished,
    ReleasePullRequestOpened, RunEnded,
};
use domain::outcome::{Outcome, ReleaserOutcome};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{
    ChangeRequests, MergedPullRequest, PullRequest, PullRequestDraft, PullRequestState,
    ReleaseDraft, Releases, Repositories,
};
use domain::ports::runner::Runner;
use domain::ports::{PortError, PortResult};
use domain::release::{
    self, Release, ReleasePullRequest, ReleaseStep, ReleaseView, Stuck, Version,
};
use domain::repo::RepoRef;
use domain::run::{Bundle, CommitId, ReleaseRun, ReleaseSpec, Releaser, RunEnd, RunId, TargetSpec};
use domain::ticket::Milestone;
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::{Publisher, event, notes};

#[derive(Debug, thiserror::Error)]
#[error("the release pull request {0} is merged but the forge gives no merge commit")]
pub struct NoMergeCommit(String);

impl<F, A, E> Publisher<F, A, E>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
{
    /// Pushes the commit of a release run to the release branch and opens the release pull
    /// request with `body`, whose note comes from `note`, for a person to merge.
    ///
    /// # Errors
    ///
    /// [`crate::PublishError::BundleMismatch`] for a bundle that does not hold `bundle`, and
    /// the forge's errors.
    pub async fn open_release_pull_request(
        &self,
        release: &Release,
        run: &RunId,
        bundle: &Bundle,
        body: String,
        note: ReleaseNoteSource,
        cause: &Cause,
    ) -> PortResult<PullRequest> {
        let _guard = self.lock(&release.repo).await;
        let fetched = self.fetch_default(&release.repo).await?;
        let tip = self
            .fetch_run(&fetched, run, &release.branch(), bundle)
            .await?;
        self.push(&fetched, &tip, &release.branch(), None, Some(run), cause)
            .await?;
        let draft = PullRequestDraft {
            title: format!("release {}", release.version),
            body,
        };
        let pull_request = self
            .forge()
            .open_release_pull_request(release, &draft)
            .await?;
        info!(%release, url = pull_request.url, "release pull request opened");
        self.record(event(
            cause,
            ReleasePullRequestOpened {
                repository: (&release.repo).into(),
                version: release.version.to_string(),
                run_id: run.0.clone(),
                pull_request: pull_request.id.number,
                url: pull_request.url.clone(),
                note: Some(note),
            },
        ))
        .await?;
        Ok(pull_request)
    }

    /// Tags the merge commit and publishes the forge release, with the note left between the
    /// markers of the release pull request; once a person removed them, with the pull requests
    /// merged since `previous`, the release pull request left out.
    ///
    /// # Errors
    ///
    /// The forge's.
    pub async fn publish_release(
        &self,
        release: &Release,
        merge_commit: &CommitId,
        release_pull_request: &PullRequest,
        previous: Option<&Version>,
        cause: &Cause,
    ) -> PortResult<String> {
        let body = self
            .forge()
            .pull_request_body(&release_pull_request.id)
            .await?;
        let notes = if let Some(notes) = release::note_in(&body) {
            notes
        } else {
            warn!(%release, "the release pull request has lost its note markers");
            let since = previous.map(|version| {
                Release {
                    repo: release.repo.clone(),
                    version: version.clone(),
                }
                .tag()
            });
            let merged: Vec<_> = self
                .forge()
                .merged_pull_requests(&release.repo, since)
                .await?
                .into_iter()
                .filter(|pr| pr.number != release_pull_request.id.number)
                .collect();
            notes::render(&merged)
        };
        let draft = ReleaseDraft {
            tag: release.tag(),
            target: merge_commit.clone(),
            notes,
        };
        let url = self.forge().publish_release(&release.repo, &draft).await?;
        info!(%release, url, "release published");
        self.record(event(
            cause,
            ReleasePublished {
                repository: (&release.repo).into(),
                version: release.version.to_string(),
                url: url.clone(),
            },
        ))
        .await?;
        Ok(url)
    }
}

/// The body of the release pull request: what merging it does, then the note between its
/// markers, and why it is not the releaser's when it is not.
fn release_body(release: &Release, notes: &str, set_aside: Option<&str>) -> String {
    let mut body = format!(
        "Releases the milestone {version}. Merging this pull request tags `{tag}` on its merge \
         commit and publishes the release with the note below, as it stands then: edit it here \
         before merging.\n\nfournil never merges it: a person does.\n\n",
        version = release.version,
        tag = release.tag(),
    );
    if let Some(reason) = set_aside {
        let _ = write!(
            body,
            "The releaser's note was set aside ({reason}): this one lists the pull requests by \
             their titles.\n\n"
        );
    }
    let _ = write!(
        body,
        "{}\n{notes}{}\n",
        release::NOTE_START,
        release::NOTE_END
    );
    body
}

/// Why a release run that ended gave no release commit.
fn failure(end: &RunEnd) -> String {
    match end {
        RunEnd::Finished {
            outcome: Outcome::Releaser(ReleaserOutcome::Failed { reason }),
        } => format!("the releaser failed: {reason}"),
        RunEnd::Finished { .. } => "the releaser gave no release commit".to_owned(),
        RunEnd::BudgetSpent => "the releaser spent its budget before it was done".to_owned(),
        RunEnd::Cancelled => "the release run was cancelled".to_owned(),
        RunEnd::Crashed { reason } => reason.clone(),
    }
}

/// A release run that ended, kept until its pull request is open.
#[derive(Clone)]
struct Prepared {
    run: RunId,
    /// The workspace whose releaser the run is.
    workspace: Uuid,
    /// The pull requests the run was given, which its note must cover.
    pull_requests: Vec<MergedPullRequest>,
    /// The reason when the run could not start.
    result: Result<ReleaseRun, String>,
    /// Whether its `run.ended` is in the log.
    reported: bool,
}

/// What the circuit keeps between ticks, in memory only: a restart forgets it, which only
/// restarts a grace delay, repeats an event once or runs a release again.
#[derive(Default)]
struct Memory {
    complete_since: HashMap<(RepoRef, u64), jiff::Timestamp>,
    reported: HashSet<(Release, String)>,
    /// The releases whose run failed: run again only after a restart.
    failed: HashSet<Release>,
    /// The releases whose run is under way.
    preparing: HashSet<Release>,
    /// The release runs that ended, until their pull request is open.
    prepared: HashMap<Release, Prepared>,
}

fn lock(memory: &Mutex<Memory>) -> MutexGuard<'_, Memory> {
    memory.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drives each repository's milestones to their releases, one release at a time and in
/// version order. The forge holds the state: each tick reads it again and takes the next step.
/// A release run goes on in the background, so that a tick never waits for it.
pub struct ReleaseCircuit<F, A, E, R> {
    publisher: Arc<Publisher<F, A, E>>,
    runner: Arc<R>,
    memory: Arc<Mutex<Memory>>,
    runs: TaskTracker,
}

impl<F, A, E, R> ReleaseCircuit<F, A, E, R>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
    R: Runner + 'static,
{
    pub fn new(publisher: Arc<Publisher<F, A, E>>, runner: R) -> Self {
        Self {
            publisher,
            runner: Arc::new(runner),
            memory: Arc::default(),
            runs: TaskTracker::new(),
        }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        lock(&self.memory)
    }

    /// Waits for the release runs under way: once the runner stops, they end with it, and
    /// the next start runs them again.
    pub async fn wait_runs(&self) {
        self.runs.close();
        self.runs.wait().await;
        self.runs.reopen();
    }

    fn forge(&self) -> &F {
        self.publisher.forge()
    }

    /// One tick for one repository, given its milestones, open and closed; a release run it
    /// starts works with `releaser`, read again before each tick, and none starts without one.
    ///
    /// # Errors
    ///
    /// The forge's. A failed release run leaves the release stuck with an event.
    pub async fn advance(
        &self,
        config: &RepositoryConfig,
        milestones: &[Milestone],
        releaser: Option<Releaser>,
        now: jiff::Timestamp,
        cause: &Cause,
    ) -> PortResult<()> {
        let repo = config.repo();
        if config.auto_release.enabled {
            self.auto_close(&repo, &config.auto_release, milestones, now, cause)
                .await?;
        }
        self.release(&repo, milestones, releaser, cause).await
    }

    async fn auto_close(
        &self,
        repo: &RepoRef,
        auto_release: &AutoRelease,
        milestones: &[Milestone],
        now: jiff::Timestamp,
        cause: &Cause,
    ) -> PortResult<()> {
        let Some((_, milestone)) = release::active(milestones) else {
            return Ok(());
        };
        let key = (repo.clone(), milestone.id);
        if !release::complete(milestone) {
            self.memory().complete_since.remove(&key);
            return Ok(());
        }
        let since = *self
            .memory()
            .complete_since
            .entry(key.clone())
            .or_insert(now);
        let grace = auto_release.grace;
        if !release::auto_close(since, now, grace, domain::ports::forge::CiStatus::Green) {
            debug!(%repo, milestone = milestone.title, %since, "complete, within its grace delay");
            return Ok(());
        }
        let head = self.forge().repository(repo).await?.default_head;
        let ci = self.forge().commit_ci(repo, &head).await?;
        if !release::auto_close(since, now, grace, ci) {
            debug!(%repo, milestone = milestone.title, ?ci, "complete, waiting on the default branch's CI");
            return Ok(());
        }
        self.forge().close_milestone(repo, milestone.id).await?;
        self.memory().complete_since.remove(&key);
        info!(%repo, milestone = milestone.title, "milestone closed");
        self.publisher
            .record(event(
                cause,
                MilestoneClosed {
                    repository: repo.into(),
                    milestone: milestone.title.clone(),
                },
            ))
            .await
    }

    /// The highest version among the closed milestones whose tag exists.
    async fn latest_release(
        &self,
        repo: &RepoRef,
        milestones: &[Milestone],
    ) -> PortResult<Option<Version>> {
        for (version, _) in release::by_version_desc(milestones)
            .into_iter()
            .filter(|(_, m)| !m.open)
        {
            let release = Release {
                repo: repo.clone(),
                version,
            };
            if self.forge().tag(repo, &release.tag()).await?.is_some() {
                return Ok(Some(release.version));
            }
        }
        Ok(None)
    }

    async fn release(
        &self,
        repo: &RepoRef,
        milestones: &[Milestone],
        releaser: Option<Releaser>,
        cause: &Cause,
    ) -> PortResult<()> {
        let latest = self.latest_release(repo, milestones).await?;
        let Some((version, milestone)) = release::pending(milestones, latest.as_ref())
            .into_iter()
            .next()
        else {
            return Ok(());
        };
        let release = Release {
            repo: repo.clone(),
            version,
        };
        let pull_request = self.forge().release_pull_request(&release).await?;
        let view = ReleaseView {
            open_issues: milestone.open_issues,
            tagged: false,
            pull_request: self.state(pull_request.as_ref()).await?,
        };
        let step = release::step(&view);
        debug!(%release, ?step, "release step");
        match (step, pull_request) {
            (ReleaseStep::Stuck(stuck), _) => self.stuck(&release, milestone, &stuck, cause).await,
            (ReleaseStep::Prepare, _) => {
                let Some(releaser) = releaser else {
                    debug!(%release, "no releaser can run, the release waits");
                    return Ok(());
                };
                self.prepare(&release, milestone, latest.as_ref(), releaser, cause)
                    .await
            }
            (ReleaseStep::Publish { merge_commit }, Some(pull_request)) => self
                .publisher
                .publish_release(
                    &release,
                    &merge_commit,
                    &pull_request,
                    latest.as_ref(),
                    cause,
                )
                .await
                .map(drop),
            _ => Ok(()),
        }
    }

    async fn state(&self, pull_request: Option<&PullRequest>) -> PortResult<ReleasePullRequest> {
        let Some(pull_request) = pull_request else {
            return Ok(ReleasePullRequest::Missing);
        };
        Ok(match pull_request.state {
            PullRequestState::Open => ReleasePullRequest::Open,
            PullRequestState::Closed => ReleasePullRequest::Closed,
            PullRequestState::Merged => ReleasePullRequest::Merged(
                self.forge()
                    .merge_commit(&pull_request.id)
                    .await?
                    .ok_or_else(|| {
                        PortError::Other(Box::new(NoMergeCommit(pull_request.url.clone())))
                    })?,
            ),
        })
    }

    /// Opens the pull request of a release run that ended, or starts one in the background.
    async fn prepare(
        &self,
        release: &Release,
        milestone: &Milestone,
        previous: Option<&Version>,
        releaser: Releaser,
        cause: &Cause,
    ) -> PortResult<()> {
        if self.memory().failed.contains(release) {
            return Ok(());
        }
        let prepared = self.memory().prepared.get(release).cloned();
        if let Some(prepared) = prepared {
            return self.open(release, milestone, prepared, cause).await;
        }
        if self.memory().preparing.contains(release) {
            debug!(%release, "release run under way");
            return Ok(());
        }
        let repo = &release.repo;
        let since = previous.map(|version| {
            Release {
                repo: repo.clone(),
                version: version.clone(),
            }
            .tag()
        });
        let pull_requests = self.forge().merged_pull_requests(repo, since).await?;
        let info = self.forge().repository(repo).await?;
        let spec = ReleaseSpec {
            run: RunId::generate(),
            target: TargetSpec {
                repo: repo.clone(),
                remote: self.forge().remote(repo).await?,
                base: info.default_head,
                checkout: info.default_branch,
            },
            version: release.version.clone(),
            model: releaser.allotment.model,
            budget: releaser.allotment.budget,
            workspace: releaser.workspace,
            pull_requests: pull_requests.clone(),
        };
        let run = spec.run.clone();
        let workspace = spec.workspace;
        info!(%release, %run, pull_requests = pull_requests.len(), "release run starting");
        self.memory().preparing.insert(release.clone());
        let runner = Arc::clone(&self.runner);
        let memory = Arc::clone(&self.memory);
        let release = release.clone();
        self.runs.spawn(async move {
            let result = match runner.release(spec).await {
                Ok(run) => Ok(run),
                Err(error @ (PortError::Transient(_) | PortError::RateLimited { .. })) => {
                    warn!(%release, %run, %error, "release run stopped, to start again");
                    lock(&memory).preparing.remove(&release);
                    return;
                }
                Err(error) => Err(error.to_string()),
            };
            let mut memory = lock(&memory);
            memory.preparing.remove(&release);
            memory.prepared.insert(
                release,
                Prepared {
                    run,
                    workspace,
                    pull_requests,
                    result,
                    reported: false,
                },
            );
        });
        Ok(())
    }

    /// Records how the release run ended, then opens the release pull request with the
    /// releaser's note when it checks out, the note of the pull requests' titles when it does
    /// not; a failed run leaves the release stuck.
    async fn open(
        &self,
        release: &Release,
        milestone: &Milestone,
        prepared: Prepared,
        cause: &Cause,
    ) -> PortResult<()> {
        if let (Ok(run), false) = (&prepared.result, prepared.reported) {
            self.publisher
                .record(event(
                    cause,
                    RunEnded::release(release, &prepared.run, prepared.workspace, run),
                ))
                .await?;
            if let Some(prepared) = self.memory().prepared.get_mut(release) {
                prepared.reported = true;
            }
        }
        let (bundle, note) = match &prepared.result {
            Ok(run) => match run.released() {
                Some(released) => released,
                None => {
                    return self
                        .fail(release, milestone, failure(&run.end), cause)
                        .await;
                }
            },
            Err(reason) => return self.fail(release, milestone, reason.clone(), cause).await,
        };
        let numbers: Vec<u64> = prepared.pull_requests.iter().map(|pr| pr.number).collect();
        let (body, source) = match note.check(&numbers) {
            Ok(()) => (
                release_body(
                    release,
                    &notes::render_note(note, &prepared.pull_requests),
                    None,
                ),
                ReleaseNoteSource::Releaser,
            ),
            Err(error) => {
                warn!(%release, %error, "the releaser's note does not check out");
                let reason = error.to_string();
                (
                    release_body(
                        release,
                        &notes::render(&prepared.pull_requests),
                        Some(&reason),
                    ),
                    ReleaseNoteSource::Titles { reason },
                )
            }
        };
        self.publisher
            .open_release_pull_request(release, &prepared.run, bundle, body, source, cause)
            .await?;
        self.memory().prepared.remove(release);
        Ok(())
    }

    /// Leaves the release stuck until a restart.
    async fn fail(
        &self,
        release: &Release,
        milestone: &Milestone,
        reason: String,
        cause: &Cause,
    ) -> PortResult<()> {
        {
            let mut memory = self.memory();
            memory.prepared.remove(release);
            memory.failed.insert(release.clone());
        }
        let stuck = Stuck::ReleaserFailed { reason };
        self.stuck(release, milestone, &stuck, cause).await
    }

    async fn stuck(
        &self,
        release: &Release,
        milestone: &Milestone,
        stuck: &Stuck,
        cause: &Cause,
    ) -> PortResult<()> {
        let reason = stuck.to_string();
        if !self
            .memory()
            .reported
            .insert((release.clone(), reason.clone()))
        {
            return Ok(());
        }
        warn!(%release, reason, "release stuck");
        self.publisher
            .record(event(
                cause,
                MilestoneStuck {
                    repository: (&release.repo).into(),
                    milestone: milestone.title.clone(),
                    reason,
                },
            ))
            .await
    }
}

#[cfg(test)]
mod tests;
