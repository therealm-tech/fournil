//! What the scheduler asks of the publisher, through the queue: a step that needs an answer the
//! queue does not have yet stops there, and is taken again from its start at a later tick, with
//! the answers it already got.

use domain::command::{Answer, Changes, Command, Publication, Report, UnderReview, Update};
use domain::observation::{Snapshot, TicketObservation};
use domain::ports::PortError;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::BrokerAccesses;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, PullRequest, Repositories, Tickets};
use domain::ports::gateway::ModelLeases;
use domain::ports::runner::Runs;
use domain::run::{CommitId, Manifest};
use domain::ticket::TicketId;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::ports::{Publisher, StuckAlerts, Workspaces};
use crate::{Error, Scheduler, Tick, workable};

/// Whether a ticket's next step waits for the answer, or only checks that nothing changed: the
/// puller reads the forges early for the first alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pace {
    Urgent,
    Routine,
}

#[derive(Debug, thiserror::Error)]
#[error("the publisher answered `{0}` with another command's report")]
struct Mismatch(String);

fn mismatch(command: &Command) -> Error {
    PortError::Other(Box::new(Mismatch(command.key()))).into()
}

impl<F, R, A, L, P, W, S, G, B> Scheduler<F, R, A, L, P, W, S, G, B>
where
    F: Tickets + ChangeRequests + Repositories,
    R: Runs,
    A: ArtifactStore,
    L: EventLog,
    P: Publisher,
    W: Workspaces,
    S: StuckAlerts,
    G: ModelLeases,
    B: BrokerAccesses,
{
    /// Files `command` for the ticket being advanced, or finds it filed. `None` while the
    /// publisher has not answered.
    pub(crate) async fn file(
        &self,
        tick: &mut Tick<'_>,
        ticket: &TicketId,
        command: &Command,
        pace: Pace,
    ) -> Result<Option<Report>, Error> {
        let workspace = tick.stay(&ticket.repo).workspace;
        tick.asked.push(command.clone());
        let answer = self
            .ports
            .publisher
            .ask(
                workspace,
                ticket,
                command,
                &tick.snapshot.cause,
                pace == Pace::Urgent,
            )
            .await?;
        Ok(match answer {
            Answer::Waiting => None,
            Answer::Done(report) => Some(report),
        })
    }

    async fn report(
        &self,
        tick: &mut Tick<'_>,
        ticket: &TicketId,
        command: &Command,
        pace: Pace,
    ) -> Result<Report, Error> {
        self.file(tick, ticket, command, pace)
            .await?
            .ok_or(Error::Waiting)
    }

    /// Has a command done whose report says nothing.
    pub(crate) async fn done(
        &self,
        tick: &mut Tick<'_>,
        ticket: &TicketId,
        command: Command,
        pace: Pace,
    ) -> Result<(), Error> {
        match self.report(tick, ticket, &command, pace).await? {
            Report::Done => Ok(()),
            _ => Err(mismatch(&command)),
        }
    }

    pub(crate) async fn publish(
        &self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        run: &Manifest,
    ) -> Result<Publication, Error> {
        let command = Command::Publish {
            run: run.run.clone(),
            title: ticket.issue.title.clone(),
        };
        let id = &ticket.issue.ticket;
        match self.report(tick, id, &command, Pace::Urgent).await? {
            Report::Published(publication) => Ok(publication),
            _ => Err(mismatch(&command)),
        }
    }

    pub(crate) async fn under_review(
        &self,
        tick: &mut Tick<'_>,
        ticket: &TicketId,
        head: &CommitId,
    ) -> Result<UnderReview, Error> {
        let command = Command::Review { head: head.clone() };
        match self.report(tick, ticket, &command, Pace::Urgent).await? {
            Report::Read(under_review) => Ok(under_review),
            _ => Err(mismatch(&command)),
        }
    }

    pub(crate) async fn changes(
        &self,
        tick: &mut Tick<'_>,
        ticket: &TicketId,
        head: &CommitId,
        pace: Pace,
    ) -> Result<Changes, Error> {
        let command = Command::Changes { head: head.clone() };
        match self.report(tick, ticket, &command, pace).await? {
            Report::Measured(changes) => Ok(changes),
            _ => Err(mismatch(&command)),
        }
    }

    pub(crate) async fn update(
        &self,
        tick: &mut Tick<'_>,
        ticket: &TicketId,
        pull_request: &PullRequest,
    ) -> Result<Update, Error> {
        let command = Command::Update {
            pull_request: pull_request.id.clone(),
            head: pull_request.head.clone(),
        };
        match self.report(tick, ticket, &command, Pace::Routine).await? {
            Report::Updated(update) => Ok(update),
            _ => Err(mismatch(&command)),
        }
    }

    /// Lets go of what the ticket's step no longer needs: all of it once the step is over, and
    /// what it did not ask for again while it waits, so that no answer outlives its question.
    pub(crate) async fn settle(&self, ticket: &TicketId, waiting: bool, asked: &[Command]) {
        let keep = if waiting { asked } else { &[] };
        if let Err(error) = self.ports.publisher.settle(ticket, keep).await {
            warn!(%ticket, %error, "cannot take back what the ticket asked of the publisher");
        }
    }

    /// Withdraws what the tickets of `filed` that this scheduler no longer works on asked for:
    /// those no longer tracked, no longer eligible, or whose repository the workspace that asked
    /// no longer works in. One the pass could not read keeps its commands.
    pub(crate) async fn withdraw(&mut self, tick: &Tick<'_>, filed: &[(Uuid, TicketId)]) {
        for (workspace, ticket) in filed {
            let works = workable(tick.directory, &ticket.repo)
                .is_some_and(|(works, _)| works.id == *workspace);
            let abandoned = match tick.snapshot.ticket(ticket) {
                _ if !works => true,
                Some(seen) => !self.eligible(tick.directory, seen),
                None => gone(tick.snapshot, ticket),
            };
            if abandoned {
                debug!(%ticket, "no longer worked on, withdrawing what it asked of the publisher");
                self.settle(ticket, false, &[]).await;
            }
        }
    }
}

/// Whether the pass shows that `ticket` is no longer tracked.
pub(crate) fn gone(snapshot: &Snapshot, ticket: &TicketId) -> bool {
    snapshot.observed(&ticket.repo) && !snapshot.tracks(ticket)
}
