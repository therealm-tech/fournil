//! The scheduler's own ports, served by the publisher, the reviewer and the release circuit.

use std::sync::Arc;

use domain::config::RepositoryConfig;
use domain::event::Cause;
use domain::outcome::Verdict;
use domain::ports::PortResult;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, PullRequest, PullRequestId, Releases, Repositories};
use domain::ports::runner::Runner;
use domain::run::{Manifest, MirrorSpec, RunId, Usd};
use domain::ticket::{Issue, Milestone, TicketId};
use scheduler::ports::{Changes, Publication, Update};

pub struct Publisher<F, A, E>(pub Arc<publisher::Publisher<F, A, E>>);

impl<F, A, E> scheduler::ports::Publisher for Publisher<F, A, E>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
{
    async fn publish(
        &self,
        issue: &Issue,
        run: &Manifest,
        cause: &Cause,
    ) -> PortResult<Publication> {
        Ok(match self.0.publish(issue, run, cause).await? {
            publisher::Publication::Opened(pull_request) => Publication::Opened(pull_request),
            publisher::Publication::Conflict { files } => Publication::Conflict { files },
        })
    }

    async fn update(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequest,
        cause: &Cause,
    ) -> PortResult<Update> {
        Ok(match self.0.update(ticket, pull_request, cause).await? {
            publisher::Update::UpToDate => Update::UpToDate,
            publisher::Update::Rebased => Update::Rebased,
            publisher::Update::Conflict { files } => Update::Conflict { files },
        })
    }

    async fn changes(&self, ticket: &TicketId) -> PortResult<Changes> {
        let changes = self.0.changes(ticket).await?;
        Ok(Changes {
            files: changes.files,
            lines: changes.lines,
        })
    }

    async fn post_verdict(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        review: &RunId,
        verdict: &Verdict,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0
            .post_verdict(ticket, pull_request, review, verdict, cause)
            .await
    }

    async fn enable_auto_merge(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0.enable_auto_merge(ticket, pull_request, cause).await
    }

    async fn rerun_ci(
        &self,
        ticket: &TicketId,
        pull_request: &PullRequestId,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0.rerun_ci(ticket, pull_request, cause).await
    }
}

pub struct Reviewer<F, A, E, R>(pub reviewer::Reviewer<F, A, E, R>);

impl<F, A, E, R> scheduler::ports::Reviewer for Reviewer<F, A, E, R>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
    R: Runner,
{
    async fn start(
        &self,
        run: RunId,
        issue: &Issue,
        pull_request: &PullRequest,
        budget: Usd,
        mirrors: &[MirrorSpec],
    ) -> PortResult<()> {
        self.0
            .start(run, issue, pull_request, budget, mirrors)
            .await
    }
}

pub struct ReleaseCircuit<F, A, E, R>(pub publisher::release::ReleaseCircuit<F, A, E, R>);

impl<F, A, E, R> scheduler::ports::ReleaseCircuit for ReleaseCircuit<F, A, E, R>
where
    F: ChangeRequests + Repositories + Releases,
    A: ArtifactStore,
    E: EventLog,
    R: Runner + 'static,
{
    async fn advance(
        &self,
        repository: &RepositoryConfig,
        milestones: &[Milestone],
        now: jiff::Timestamp,
        cause: &Cause,
    ) -> PortResult<()> {
        self.0.advance(repository, milestones, now, cause).await
    }
}
