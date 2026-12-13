//! The release circuit: a closed milestone becomes a release pull request that a person
//! merges, then a tag on its merge commit and a forge release.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use domain::config::{AutoRelease, RepositoryConfig};
use domain::event::{
    Cause, MilestoneClosed, MilestoneStuck, ReleasePublished, ReleasePullRequestOpened,
};
use domain::ports::artifacts::ArtifactStore;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{
    ChangeRequests, PullRequest, PullRequestDraft, PullRequestState, ReleaseDraft, Releases,
    Repositories,
};
use domain::ports::runner::Runner;
use domain::ports::{PortError, PortResult};
use domain::release::{
    self, Release, ReleasePullRequest, ReleaseStep, ReleaseView, Stuck, Version,
};
use domain::repo::RepoRef;
use domain::run::{Bundle, CommitId, ReleaseSpec, RunId, TargetSpec};
use domain::ticket::Milestone;
use tracing::{debug, info, warn};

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
    /// request, for a person to merge.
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
            body: format!(
                "Releases the milestone {version}. Merging this pull request tags `{tag}` on \
                 its merge commit and publishes the release.\n\nfournil never merges it: a \
                 person does.",
                version = release.version,
                tag = release.tag(),
            ),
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
            },
        ))
        .await?;
        Ok(pull_request)
    }

    /// Tags the merge commit and publishes the forge release, its notes listing the pull
    /// requests merged since `previous`, the release pull request left out.
    ///
    /// # Errors
    ///
    /// The forge's.
    pub async fn publish_release(
        &self,
        release: &Release,
        merge_commit: &CommitId,
        previous: Option<&Version>,
        release_pull_request: u64,
        cause: &Cause,
    ) -> PortResult<String> {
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
            .filter(|pr| pr.number != release_pull_request)
            .collect();
        let draft = ReleaseDraft {
            tag: release.tag(),
            target: merge_commit.clone(),
            notes: notes::render(&merged),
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

/// What the circuit keeps between ticks, in memory only: a restart forgets it, which only
/// restarts a grace delay or repeats an event once.
#[derive(Default)]
struct Memory {
    complete_since: HashMap<(RepoRef, u64), jiff::Timestamp>,
    reported: HashSet<(Release, String)>,
    /// The releases whose script failed: run again only after a restart.
    failed: HashSet<Release>,
}

/// Drives each repository's milestones to their releases, one release at a time and in
/// version order. The forge holds the state: each tick reads it again and takes the next step.
pub struct ReleaseCircuit<F, A, E, R> {
    publisher: Arc<Publisher<F, A, E>>,
    runner: R,
    memory: Mutex<Memory>,
}

impl<F, A, E, R> ReleaseCircuit<F, A, E, R>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
    R: Runner,
{
    pub fn new(publisher: Arc<Publisher<F, A, E>>, runner: R) -> Self {
        Self {
            publisher,
            runner,
            memory: Mutex::default(),
        }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn forge(&self) -> &F {
        self.publisher.forge()
    }

    /// One tick for one repository, given its milestones, open and closed.
    ///
    /// # Errors
    ///
    /// The forge's and the runner's, except a failing release script, which leaves the
    /// release stuck with an event.
    pub async fn advance(
        &self,
        config: &RepositoryConfig,
        milestones: &[Milestone],
        now: jiff::Timestamp,
        cause: &Cause,
    ) -> PortResult<()> {
        let repo = config.repo();
        if config.auto_release.enabled {
            self.auto_close(&repo, &config.auto_release, milestones, now, cause)
                .await?;
        }
        self.release(&repo, milestones, cause).await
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
        cause: &Cause,
    ) -> PortResult<()> {
        let released = self.latest_release(repo, milestones).await?;
        let Some((version, milestone)) = release::pending(milestones, released.as_ref())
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
            (ReleaseStep::Prepare, _) => self.prepare(&release, milestone, cause).await,
            (ReleaseStep::Publish { merge_commit }, Some(pull_request)) => self
                .publisher
                .publish_release(
                    &release,
                    &merge_commit,
                    released.as_ref(),
                    pull_request.id.number,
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

    async fn prepare(
        &self,
        release: &Release,
        milestone: &Milestone,
        cause: &Cause,
    ) -> PortResult<()> {
        if self.memory().failed.contains(release) {
            return Ok(());
        }
        let repo = &release.repo;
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
        };
        let run = spec.run.clone();
        info!(%release, %run, "running scripts/release.sh");
        match self.runner.release(spec).await {
            Ok(bundle) => self
                .publisher
                .open_release_pull_request(release, &run, &bundle, cause)
                .await
                .map(drop),
            Err(PortError::Other(error)) => {
                self.memory().failed.insert(release.clone());
                let stuck = Stuck::ScriptFailed {
                    reason: error.to_string(),
                };
                self.stuck(release, milestone, &stuck, cause).await
            }
            Err(error) => Err(error),
        }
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
