//! The next step of a ticket, state by state.
//!
//! A step that changes the label and starts a run sets the label first, so that a crash in
//! between leaves a state whose own step finds what to do from the artifact store. Leaving
//! `waiting-user` is the exception: the run is asked for first, since the replies it answers would
//! no longer count once the label had moved.

use domain::command::{Command, Publication, Update};
use domain::event::{
    QuestionsPosted, ReplyReceived, RunStarted, Spending, TicketBudgetExceeded, TicketEscalated,
    TicketMoved, TicketStuck, role_name,
};
use domain::lifecycle::{Allowance, Asker, Next, Requester, Trigger};
use domain::observation::TicketObservation;
use domain::outcome::{AuthorOutcome, Outcome, ReviewComment, Role, SpecCheckOutcome, Verdict};
use domain::ports::PortError;
use domain::ports::artifacts::ArtifactStore;
use domain::ports::broker::{self, BrokerAccesses};
use domain::ports::event_log::EventLog;
use domain::ports::forge::{
    ChangeRequests, CiStatus, PullRequest, PullRequestState, Repositories, Tickets,
};
use domain::ports::gateway::ModelLeases;
use domain::ports::runner::Runs;
use domain::repo::RepoRef;
use domain::run::{
    Allotment, CommitId, Feedback, Manifest, MirrorSpec, RunEnd, RunId, RunInput, RunSpec,
    SessionId, TargetSpec, TicketText, WorkspaceSpec,
};
use domain::ticket::{Comment, DependencyStatus, TicketState};
use tracing::{debug, info, warn};

use crate::history::{History, Reach, RunStatus};
use crate::ports::{Publisher, StuckAlerts, Workspaces};
use crate::publishing::Pace;
use crate::{Error, NoRun, Scheduler, Tick, comments, gates, older_than, plan, trust, workable};

/// Where a ticket's dependencies leave it.
enum Prerequisites {
    Met,
    Unmet,
    Unsatisfiable(String),
}

/// A spec-check or author run to start.
struct Request {
    role: Role,
    resume: Option<SessionId>,
    input: RunInput,
}

impl Request {
    fn fresh(role: Role, ticket: &TicketObservation) -> Self {
        Self {
            role,
            resume: None,
            input: RunInput::Ticket(text_of(ticket)),
        }
    }

    /// Continues the session of the last run of `role`, or starts over from the ticket when
    /// [`History::session_of`] has none to continue.
    fn resume(
        role: Role,
        ticket: &TicketObservation,
        history: &History<'_>,
        feedback: Feedback,
    ) -> Self {
        if let Some(session) = history.session_of(role) {
            return Self {
                role,
                resume: Some(session.clone()),
                input: RunInput::FollowUp(feedback),
            };
        }
        // Why an attempt failed is the word of an agent, which the forge never showed.
        let feedback = match feedback {
            Feedback::ChangesRequested { comments, .. } => Feedback::ChangesRequested {
                comments,
                stopped: None,
            },
            feedback => feedback,
        };
        match history.without_session(role) {
            Some(before) if !matches!(feedback, Feedback::Retry { .. }) => Self {
                role,
                resume: None,
                input: RunInput::Restart {
                    ticket: text_of(ticket),
                    questions: questions_of(before),
                    feedback,
                },
            },
            _ => Self::fresh(role, ticket),
        }
    }
}

fn text_of(ticket: &TicketObservation) -> TicketText {
    TicketText {
        title: ticket.issue.title.clone(),
        body: ticket.issue.body.clone(),
    }
}

fn questions_of(run: &Manifest) -> Vec<String> {
    match &run.end {
        Some(RunEnd::Finished {
            outcome:
                Outcome::Author(AuthorOutcome::NeedsInput { questions })
                | Outcome::SpecCheck(SpecCheckOutcome::NeedsInput { questions }),
        }) => questions.clone(),
        _ => Vec::new(),
    }
}

/// What sends a ticket back to its author, and how to say it to a person when nothing is left.
struct Loop {
    from: TicketState,
    trigger: fn(Allowance) -> Trigger,
    feedback: Feedback,
    what: &'static str,
}

fn reach(tick: &Tick<'_>, repo: &RepoRef) -> Reach {
    let workspace = tick.plan().workspace;
    Reach {
        repositories: workspace.beside(repo).into_iter().cloned().collect(),
        projects: workspace
            .projects_of(repo)
            .map(|project| project.to_string())
            .collect(),
    }
}

/// Whether the ticket spent its budget's amount per ticket. A run that ended with its budget
/// spent when the ticket did not is one the day stopped: its ticket goes on once the day allows.
fn ticket_spent(tick: &Tick<'_>, history: &History<'_>) -> bool {
    history.usage().spends(tick.plan().per_ticket())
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
    pub(crate) async fn advance(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
    ) -> Result<(), Error> {
        let manifests = self.ports.artifacts.manifests(&ticket.issue.ticket).await?;
        // The pass settled no lease of a run it listed as active: one that ended since with the
        // database away has a manifest short of what it spent, which the next run would be given.
        if let Some(run) = manifests
            .iter()
            .find(|m| m.end.is_some() && tick.active.contains(&m.run))
        {
            debug!(ticket = %ticket.issue.ticket, run = %run.run, "a run ended during this pass, leaving its ticket for the next");
            return Ok(());
        }
        // Every run of the ticket, not only those since `ready`: the run a new `ready` cancels
        // started before it.
        self.report_ends(tick, &manifests).await;
        if ticket.issue.state == TicketState::NeedsHuman {
            return Ok(());
        }
        // A merged pull request is past stopping: its state closes the issue, except `publishing`,
        // which does not look at it.
        let merged = ticket.issue.state != TicketState::Publishing
            && ticket
                .pull_request
                .as_ref()
                .is_some_and(|p| p.state == PullRequestState::Merged);
        if let Some(edit) = &ticket.issue.edited
            && !merged
        {
            let what = edit.by.as_ref().map_or_else(
                || "the issue may have been edited".to_owned(),
                |by| format!("{} edited the issue", by.login),
            );
            let reason =
                format!("{what} after it was set ready, and a maintainer has to read it again");
            return self
                .stop(tick, ticket, &manifests, Trigger::IssueEdited, &reason)
                .await;
        }
        let directory = tick.directory;
        let (workspace, defaults) = workable(directory, &ticket.issue.ticket.repo)
            .expect("only the tickets of a workspace with defaults are advanced");
        tick.plan = match plan::resolve(workspace, defaults, &ticket.issue) {
            Ok(plan) => Some(plan),
            Err(unresolved) => {
                let trigger = unresolved.trigger();
                return self
                    .stop(tick, ticket, &manifests, trigger, &unresolved.to_string())
                    .await;
            }
        };
        if ticket.issue.state == TicketState::Ready {
            return self.restart(tick, ticket, &manifests).await;
        }
        let active = tick.active.clone();
        let stay = tick.stay(&ticket.issue.ticket.repo);
        let reach = reach(tick, &ticket.issue.ticket.repo);
        let history = History::new(&manifests, ticket.issue.ready_at, stay, &active, reach);
        debug!(
            ticket = %ticket.issue.ticket,
            state = %ticket.issue.state,
            runs = manifests.len(),
            "advancing"
        );
        match ticket.issue.state {
            TicketState::Ready | TicketState::NeedsHuman => Ok(()),
            TicketState::SpecCheck => self.spec_check(tick, ticket, &history).await,
            TicketState::WaitingUser => self.waiting_user(tick, ticket, &history).await,
            TicketState::Blocked => self.blocked(tick, ticket).await,
            TicketState::Queued => self.queued(tick, ticket, &history).await,
            TicketState::Running => self.running(tick, ticket, &history).await,
            TicketState::Publishing => self.publishing(tick, ticket, &history).await,
            TicketState::Ci => self.ci(tick, ticket, &history).await,
            TicketState::Review => self.review(tick, ticket, &history).await,
            TicketState::Merging => self.merging(tick, ticket, &history).await,
            TicketState::AwaitingMerge => {
                self.pull_request(tick, ticket, &history).await?;
                Ok(())
            }
        }
    }

    /// The ticket cannot go on from any state, as when its labels name no profile it can run
    /// with: a person settles it, then sets `ready` again. Its runs are stopped, even one of an
    /// earlier start.
    async fn stop(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        manifests: &[Manifest],
        trigger: Trigger,
        reason: &str,
    ) -> Result<(), Error> {
        for run in manifests.iter().filter(|m| tick.active.contains(&m.run)) {
            info!(ticket = %ticket.issue.ticket, run = %run.run, reason, "the ticket cannot go on, stopping the run");
            self.ports.runs.cancel(&run.run).await?;
        }
        self.needs_human(tick, ticket, ticket.issue.state, trigger, reason, None)
            .await
    }

    /// `ready` starts the ticket from scratch: a run of an earlier start is stopped, and the next
    /// pass, which settles its lease, starts the ticket.
    async fn restart(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        manifests: &[Manifest],
    ) -> Result<(), Error> {
        let mut stopped = false;
        for run in manifests.iter().filter(|m| tick.active.contains(&m.run)) {
            info!(ticket = %ticket.issue.ticket, run = %run.run, "ready set again, stopping the earlier run");
            self.ports.runs.cancel(&run.run).await?;
            stopped = true;
        }
        if stopped {
            return Ok(());
        }
        self.transition(
            tick,
            ticket,
            TicketState::Ready,
            Trigger::SpecCheckStarted,
            None,
        )
        .await?;
        let active = tick.active.clone();
        let stay = tick.stay(&ticket.issue.ticket.repo);
        let reach = reach(tick, &ticket.issue.ticket.repo);
        let history = History::new(manifests, ticket.issue.ready_at, stay, &active, reach);
        self.start_spec_check(
            tick,
            ticket,
            &history,
            Request::fresh(Role::SpecCheck, ticket),
        )
        .await
    }

    async fn spec_check(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) -> Result<(), Error> {
        let Some(run) = history.last_of(Role::SpecCheck) else {
            let request = Request::fresh(Role::SpecCheck, ticket);
            return self.start_spec_check(tick, ticket, history, request).await;
        };
        match history.status(run) {
            RunStatus::Active => Ok(()),
            RunStatus::Ended(RunEnd::BudgetSpent) if ticket_spent(tick, history) => {
                self.budget_spent(tick, ticket, history, TicketState::SpecCheck)
                    .await
            }
            RunStatus::Ended(
                end @ (RunEnd::Crashed { .. }
                | RunEnd::ToolsUnavailable { .. }
                | RunEnd::Cancelled
                | RunEnd::TimedOut
                | RunEnd::BudgetSpent),
            ) if history.failures_in_a_row(Role::SpecCheck) >= tick.plan().attempts.get() => {
                warn!(ticket = %ticket.issue.ticket, run = %run.run, ?end, "the spec check keeps ending without an outcome");
                self.needs_human(
                    tick,
                    ticket,
                    TicketState::SpecCheck,
                    Trigger::SpecCheckFailed,
                    "the spec check keeps ending without an outcome",
                    Some(&run.run),
                )
                .await
            }
            RunStatus::Interrupted
            | RunStatus::Ended(
                RunEnd::Crashed { .. }
                | RunEnd::ToolsUnavailable { .. }
                | RunEnd::Cancelled
                | RunEnd::ConnectionUnusable
                | RunEnd::TimedOut
                | RunEnd::BudgetSpent,
            ) => {
                let request = Request::fresh(Role::SpecCheck, ticket);
                self.start_spec_check(tick, ticket, history, request).await
            }
            RunStatus::Ended(RunEnd::Finished {
                outcome: Outcome::SpecCheck(SpecCheckOutcome::Ready),
            }) => self.spec_passed(tick, ticket).await,
            RunStatus::Ended(RunEnd::Finished {
                outcome: Outcome::SpecCheck(SpecCheckOutcome::NeedsInput { questions }),
            }) => {
                self.ask(tick, ticket, Trigger::SpecQuestions, run, questions)
                    .await
            }
            RunStatus::Ended(RunEnd::Finished { outcome }) => {
                warn!(ticket = %ticket.issue.ticket, role = ?outcome.role(), "a spec check run ended with another role's outcome");
                Ok(())
            }
        }
    }

    /// The spec check runs before the dependency check, so its questions come first.
    async fn spec_passed(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
    ) -> Result<(), Error> {
        match Self::prerequisites(tick, ticket) {
            Prerequisites::Unsatisfiable(reason) => {
                self.needs_human(
                    tick,
                    ticket,
                    TicketState::SpecCheck,
                    Trigger::DependencyUnsatisfiable,
                    &reason,
                    None,
                )
                .await
            }
            Prerequisites::Met => {
                let trigger = Trigger::SpecPassed {
                    prerequisites_met: true,
                };
                self.transition(tick, ticket, TicketState::SpecCheck, trigger, None)
                    .await
            }
            Prerequisites::Unmet => {
                let trigger = Trigger::SpecPassed {
                    prerequisites_met: false,
                };
                self.transition(tick, ticket, TicketState::SpecCheck, trigger, None)
                    .await
            }
        }
    }

    async fn waiting_user(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) -> Result<(), Error> {
        let Some(asker) = history.last() else {
            warn!(ticket = %ticket.issue.ticket, "waiting for a user, but no run asked anything");
            return Ok(());
        };
        let (to, questions) = match &asker.end {
            Some(RunEnd::Finished {
                outcome: Outcome::SpecCheck(SpecCheckOutcome::NeedsInput { questions }),
            }) => (Asker::SpecCheck, questions),
            Some(RunEnd::Finished {
                outcome: Outcome::Author(AuthorOutcome::NeedsInput { questions }),
            }) => (Asker::Author, questions),
            _ => return self.answered_before_a_crash(tick, ticket, asker).await,
        };
        let Some(question) = comments::find_question(&ticket.comments, asker) else {
            return self.post_questions(tick, ticket, asker, questions).await;
        };
        let replies = trust::trusted_replies(&ticket.comments, question.created_at);
        if !replies.is_empty() {
            return self.answer(tick, ticket, history, asker, to, replies).await;
        }
        if let Some(limit) = self.config.timing.close_unanswered_after
            && older_than(tick.now, question.created_at, limit)
        {
            info!(ticket = %ticket.issue.ticket, "the questions stayed unanswered, closing the issue");
            self.ports
                .forge
                .comment(&ticket.issue.ticket, &comments::closing())
                .await?;
            self.ports.forge.close(&ticket.issue.ticket).await?;
            return self
                .transition(
                    tick,
                    ticket,
                    TicketState::WaitingUser,
                    Trigger::IssueClosed,
                    None,
                )
                .await;
        }
        if older_than(
            tick.now,
            comments::last_recall(&ticket.comments, question),
            self.config.timing.reminder_interval,
        ) {
            debug!(ticket = %ticket.issue.ticket, "reminding a maintainer of the questions");
            let body = comments::reminder(&ticket.issue.contact().login);
            self.ports
                .forge
                .comment(&ticket.issue.ticket, &body)
                .await?;
        }
        Ok(())
    }

    /// A run started on a reply, then fournil stopped before moving the label.
    async fn answered_before_a_crash(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        run: &Manifest,
    ) -> Result<(), Error> {
        let to = match run.role {
            Role::SpecCheck => Asker::SpecCheck,
            Role::Author => Asker::Author,
            role @ Role::Reviewer => {
                warn!(ticket = %ticket.issue.ticket, ?role, "waiting for a user after a run that asks nothing");
                return Ok(());
            }
        };
        self.transition(
            tick,
            ticket,
            TicketState::WaitingUser,
            Trigger::TrustedReply { to },
            Some(&run.run),
        )
        .await
    }

    async fn answer(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        asker: &Manifest,
        to: Asker,
        replies: Vec<Comment>,
    ) -> Result<(), Error> {
        let from: Vec<_> = replies.iter().map(|r| r.author.login.clone()).collect();
        let role = asker.role;
        let request = Request::resume(role, ticket, history, Feedback::Answers { replies });
        match self.start_run(tick, ticket, history, request).await? {
            Ok(run) => {
                for login in from {
                    let reply = ReplyReceived {
                        ticket: (&ticket.issue.ticket).into(),
                        run_id: run.0.clone(),
                        from: login,
                    };
                    self.log(tick, reply).await;
                }
                self.transition(
                    tick,
                    ticket,
                    TicketState::WaitingUser,
                    Trigger::TrustedReply { to },
                    Some(&run),
                )
                .await?;
                if role == Role::Author {
                    Self::occupy_slot(tick, ticket);
                }
                Ok(())
            }
            Err(NoRun::Wait) => Ok(()),
            Err(NoRun::Model(trigger, reason)) => {
                self.needs_human(
                    tick,
                    ticket,
                    TicketState::WaitingUser,
                    trigger,
                    &reason,
                    None,
                )
                .await
            }
            Err(NoRun::Ticket) => {
                self.transition(
                    tick,
                    ticket,
                    TicketState::WaitingUser,
                    Trigger::TrustedReply { to },
                    None,
                )
                .await?;
                let state = match to {
                    Asker::SpecCheck => TicketState::SpecCheck,
                    Asker::Author => TicketState::Running,
                };
                self.budget_spent(tick, ticket, history, state).await
            }
        }
    }

    async fn blocked(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
    ) -> Result<(), Error> {
        match Self::prerequisites(tick, ticket) {
            Prerequisites::Met => {
                self.transition(
                    tick,
                    ticket,
                    TicketState::Blocked,
                    Trigger::PrerequisitesMet,
                    None,
                )
                .await
            }
            Prerequisites::Unsatisfiable(reason) => {
                self.needs_human(
                    tick,
                    ticket,
                    TicketState::Blocked,
                    Trigger::DependencyUnsatisfiable,
                    &reason,
                    None,
                )
                .await
            }
            Prerequisites::Unmet => self.report_stuck(tick, ticket).await,
        }
    }

    /// Sends `ticket.stuck` once per time the ticket is blocked. The alert is recorded after
    /// the event, so a crash in between sends it twice rather than never.
    async fn report_stuck(
        &mut self,
        tick: &Tick<'_>,
        ticket: &TicketObservation,
    ) -> Result<(), Error> {
        let id = &ticket.issue.ticket;
        let Some(since) = ticket.issue.state_since else {
            debug!(ticket = %id, "the forge does not show since when the ticket is blocked");
            return Ok(());
        };
        if !older_than(tick.now, since, self.config.timing.stuck_after)
            || self.memory.reported_stuck.get(id) == Some(&since)
        {
            return Ok(());
        }
        if self.ports.stuck_alerts.last(id).await? != Some(since) {
            let stuck = TicketStuck {
                ticket: id.into(),
                blocked_since: since,
                waits_on: ticket
                    .dependencies
                    .iter()
                    .filter(|d| d.status != DependencyStatus::Merged)
                    .map(|d| (&d.ticket).into())
                    .collect(),
            };
            if !self.log(tick, stuck).await {
                return Ok(());
            }
            info!(ticket = %id, %since, "blocked for too long");
            if let Err(error) = self.ports.stuck_alerts.record(id, since).await {
                warn!(ticket = %id, %error, "cannot record that the ticket was reported stuck");
            }
        }
        self.memory.reported_stuck.insert(id.clone(), since);
        Ok(())
    }

    async fn queued(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) -> Result<(), Error> {
        match Self::prerequisites(tick, ticket) {
            Prerequisites::Unsatisfiable(reason) => {
                return self
                    .needs_human(
                        tick,
                        ticket,
                        TicketState::Queued,
                        Trigger::DependencyUnsatisfiable,
                        &reason,
                        None,
                    )
                    .await;
            }
            Prerequisites::Unmet => return Ok(()),
            Prerequisites::Met => {}
        }
        let repo = &ticket.issue.ticket.repo;
        let limit = tick.settings(repo).concurrency.get();
        let running = tick.running.get(repo).copied().unwrap_or_default();
        if running >= limit {
            debug!(ticket = %ticket.issue.ticket, running, limit, "no free slot");
            return Ok(());
        }
        match self.allot(tick, repo, history, Role::Author).await? {
            Err(NoRun::Wait) => return Ok(()),
            Err(NoRun::Model(trigger, reason)) => {
                return self
                    .needs_human(tick, ticket, TicketState::Queued, trigger, &reason, None)
                    .await;
            }
            Ok(_) | Err(NoRun::Ticket) => {}
        }
        self.transition(tick, ticket, TicketState::Queued, Trigger::SlotFree, None)
            .await?;
        Self::occupy_slot(tick, ticket);
        self.start_author(tick, ticket, history, Request::fresh(Role::Author, ticket))
            .await
    }

    async fn running(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) -> Result<(), Error> {
        let Some(run) = history.last_of(Role::Author) else {
            let request = Request::fresh(Role::Author, ticket);
            return self.start_author(tick, ticket, history, request).await;
        };
        // The run they were for did not start, or the author's last run would be a later one: its
        // outcome is of the change reviewed, and following it would pay for the same review again.
        if let Some(comments) = history.unstarted_review() {
            return self.answer_review(tick, ticket, history, comments).await;
        }
        match history.status(run) {
            RunStatus::Active => Ok(()),
            RunStatus::Ended(RunEnd::BudgetSpent) if ticket_spent(tick, history) => {
                self.budget_spent(tick, ticket, history, TicketState::Running)
                    .await
            }
            RunStatus::Interrupted
            | RunStatus::Ended(
                RunEnd::Cancelled | RunEnd::ConnectionUnusable | RunEnd::BudgetSpent,
            ) => {
                info!(ticket = %ticket.issue.ticket, run = %run.run, "resuming a run stopped before its end");
                let repo = &ticket.issue.ticket.repo;
                let reason = "the previous run was interrupted".into();
                let feedback = match self.allot(tick, repo, history, Role::Author).await? {
                    Ok(_) => self.after_a_stop(tick, ticket, history, reason).await?,
                    Err(NoRun::Wait) => return Ok(()),
                    Err(NoRun::Model(..) | NoRun::Ticket) => Feedback::Retry { reason },
                };
                let request = Request::resume(Role::Author, ticket, history, feedback);
                self.start_author(tick, ticket, history, request).await
            }
            RunStatus::Ended(RunEnd::Crashed { reason }) => {
                self.retry(tick, ticket, history, reason.clone()).await
            }
            RunStatus::Ended(RunEnd::TimedOut) => {
                let reason = "the previous run went past the longest a run may last".into();
                self.retry(tick, ticket, history, reason).await
            }
            RunStatus::Ended(RunEnd::ToolsUnavailable { reason }) => {
                let reason = format!("the repository's tools could not be prepared: {reason}");
                self.retry(tick, ticket, history, reason).await
            }
            RunStatus::Ended(RunEnd::Finished {
                outcome: Outcome::Author(outcome),
            }) => self.authored(tick, ticket, history, run, outcome).await,
            RunStatus::Ended(RunEnd::Finished { outcome }) => {
                warn!(ticket = %ticket.issue.ticket, role = ?outcome.role(), "an author run ended with another role's outcome");
                Ok(())
            }
        }
    }

    /// What to give the author after a run that `reason` stopped: the changes requested that no
    /// run answered, which that one may never have read.
    async fn after_a_stop(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        reason: String,
    ) -> Result<Feedback, Error> {
        let review = history.unanswered_review();
        let people = self.requested_by_maintainers(tick, ticket, history).await?;
        if review.is_none() && people.is_none() {
            return Ok(Feedback::Retry { reason });
        }
        let mut comments = review.unwrap_or_default().to_vec();
        comments.extend(people.unwrap_or_default());
        Ok(Feedback::ChangesRequested {
            comments,
            stopped: Some(reason),
        })
    }

    /// What maintainers requested that no author run answered. The puller reads no pull request in
    /// `running`, and once the next run answers, what a person requested before it counts as seen.
    async fn requested_by_maintainers(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) -> Result<Option<Vec<ReviewComment>>, Error> {
        let id = &ticket.issue.ticket;
        if history.published().is_none() {
            return Ok(None);
        }
        // Kept for the tick, unlike the pull request, which each tick would read again as long as
        // the run cannot start without the context.
        self.workspace(tick, &id.repo).await?;
        let Some(mut pull_request) = self.ports.forge.pull_request(id).await? else {
            return Ok(None);
        };
        if pull_request.cap_change_requests() {
            warn!(ticket = %id, "the requested changes hold too much text, cutting it short");
        }
        Ok(pull_request.requested_since(history.answered().map(|m| m.started_at)))
    }

    /// Asks again for the author run a review sent the ticket back for.
    async fn answer_review(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        comments: &[ReviewComment],
    ) -> Result<(), Error> {
        let id = &ticket.issue.ticket;
        debug!(ticket = %id, "the author never started on the changes the review requested");
        // An author whose clock is behind the reviewer's never shows as started since the review:
        // its run going is left to end, and the attempts bound those that follow.
        if !history.going().is_empty() {
            return Ok(());
        }
        let allowance = history.allowance(tick.plan().per_ticket(), tick.plan().attempts);
        match allowance {
            Allowance::Left => {}
            Allowance::BudgetSpent => {
                return self
                    .budget_spent(tick, ticket, history, TicketState::Running)
                    .await;
            }
            Allowance::AttemptsSpent => {
                return self
                    .needs_human(
                        tick,
                        ticket,
                        TicketState::Running,
                        Trigger::AuthorFailed { allowance },
                        "the reviewer requested changes, and no attempt is left",
                        None,
                    )
                    .await;
            }
        }
        if let Err(NoRun::Wait) = self.allot(tick, &id.repo, history, Role::Author).await? {
            return Ok(());
        }
        let mut comments = comments.to_vec();
        let people = self.requested_by_maintainers(tick, ticket, history).await?;
        comments.extend(people.unwrap_or_default());
        let feedback = Feedback::ChangesRequested {
            comments,
            stopped: None,
        };
        let request = Request::resume(Role::Author, ticket, history, feedback);
        self.start_author(tick, ticket, history, request).await
    }

    async fn authored(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        run: &Manifest,
        outcome: &AuthorOutcome,
    ) -> Result<(), Error> {
        let from = TicketState::Running;
        match outcome {
            AuthorOutcome::Done { .. } => {
                self.transition(tick, ticket, from, Trigger::AuthorDone, Some(&run.run))
                    .await
            }
            AuthorOutcome::NeedsInput { questions } => {
                self.ask(tick, ticket, Trigger::AuthorQuestions, run, questions)
                    .await
            }
            AuthorOutcome::NothingToDo { reason } => {
                let reason = format!("the author found nothing to do: {reason}");
                self.needs_human(
                    tick,
                    ticket,
                    from,
                    Trigger::NothingToDo,
                    &reason,
                    Some(&run.run),
                )
                .await
            }
            AuthorOutcome::Flaky { reason } => {
                let pull_request = self
                    .ports
                    .forge
                    .pull_request(&ticket.issue.ticket)
                    .await?
                    .filter(|p| p.state == PullRequestState::Open);
                let Some(pull_request) = pull_request else {
                    return self.retry(tick, ticket, history, reason.clone()).await;
                };
                info!(ticket = %ticket.issue.ticket, %reason, "the failure is flaky, running CI again");
                let rerun = Command::RerunCi {
                    pull_request: pull_request.id,
                    run: run.run.clone(),
                };
                self.done(tick, &ticket.issue.ticket, rerun, Pace::Urgent)
                    .await?;
                self.transition(tick, ticket, from, Trigger::AuthorFlaky, Some(&run.run))
                    .await
            }
            AuthorOutcome::Failed { reason } => {
                self.retry(tick, ticket, history, reason.clone()).await
            }
        }
    }

    async fn retry(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        reason: String,
    ) -> Result<(), Error> {
        // The forge is read only for a run that can start: one that does not answer must not keep
        // the ticket from a person.
        let feedback = match history.allowance(tick.plan().per_ticket(), tick.plan().attempts) {
            Allowance::Left => {
                let repo = &ticket.issue.ticket.repo;
                match self.allot(tick, repo, history, Role::Author).await? {
                    Ok(_) => self.after_a_stop(tick, ticket, history, reason).await?,
                    Err(NoRun::Wait) => return Ok(()),
                    Err(NoRun::Model(..) | NoRun::Ticket) => Feedback::Retry { reason },
                }
            }
            Allowance::AttemptsSpent | Allowance::BudgetSpent => Feedback::Retry { reason },
        };
        let back = Loop {
            from: TicketState::Running,
            trigger: |allowance| Trigger::AuthorFailed { allowance },
            feedback,
            what: "the author failed",
        };
        self.back_to_author(tick, ticket, history, back).await
    }

    async fn publishing(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) -> Result<(), Error> {
        let Some(run) = history.last_of(Role::Author).filter(|m| m.bundle.is_some()) else {
            warn!(ticket = %ticket.issue.ticket, "publishing, but the last author run left no commits");
            return Ok(());
        };
        match self.publish(tick, ticket, run).await? {
            Publication::Opened(pull_request) => {
                info!(ticket = %ticket.issue.ticket, url = %pull_request.url, "pull request opened");
                self.transition(
                    tick,
                    ticket,
                    TicketState::Publishing,
                    Trigger::PullRequestOpened,
                    Some(&run.run),
                )
                .await
            }
            Publication::Conflict { files } => {
                let back = Loop {
                    from: TicketState::Publishing,
                    trigger: |allowance| Trigger::RebaseConflict { allowance },
                    feedback: Feedback::RebaseConflict { files },
                    what: "the change conflicts with the default branch",
                };
                self.back_to_author(tick, ticket, history, back).await
            }
        }
    }

    async fn ci(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) -> Result<(), Error> {
        // Before a change request sends the ticket back to its author, or has it wait for the
        // next day's budget.
        if let Some(observed) = &ticket.pull_request
            && observed.state == PullRequestState::Open
            && observed.auto_merge
        {
            self.turn_auto_merge_off(tick, ticket, Pace::Urgent).await?;
        }
        let Some(pull_request) = self.pull_request(tick, ticket, history).await? else {
            return Ok(());
        };
        match pull_request.ci {
            CiStatus::Green | CiStatus::None => {
                self.transition(tick, ticket, TicketState::Ci, Trigger::CiGreen, None)
                    .await
            }
            CiStatus::Red => {
                let failures = self.ports.forge.ci_failures(&pull_request.id).await?;
                let back = Loop {
                    from: TicketState::Ci,
                    trigger: |allowance| Trigger::CiRed { allowance },
                    feedback: Feedback::CiFailed { failures },
                    what: "CI failed",
                };
                self.back_to_author(tick, ticket, history, back).await
            }
            CiStatus::Pending { since } => {
                if older_than(tick.now, since, self.config.timing.ci_timeout) {
                    let reason = "CI stayed pending past its timeout";
                    return self
                        .needs_human(
                            tick,
                            ticket,
                            TicketState::Ci,
                            Trigger::CiTimedOut,
                            reason,
                            None,
                        )
                        .await;
                }
                Ok(())
            }
        }
    }

    async fn review(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) -> Result<(), Error> {
        let Some(pull_request) = self.pull_request(tick, ticket, history).await? else {
            return Ok(());
        };
        // Before any step that reads the branch through git, as in `merging`: auto-merge is on
        // for a pass before the label leaves `review`, and a push may come meanwhile.
        if pull_request.auto_merge && history.approved_head() != Some(&pull_request.head) {
            self.turn_auto_merge_off(tick, ticket, Pace::Urgent).await?;
        }
        let author = history.last_of(Role::Author);
        let entered = self
            .memory
            .entered
            .get(&ticket.issue.ticket)
            .filter(|(state, _)| *state == TicketState::Review)
            .map(|(_, at)| *at);
        let after = author
            .map(|m| m.ended_at.unwrap_or(m.started_at))
            .max(entered);
        let review = history
            .last_of(Role::Reviewer)
            .filter(|m| after.is_none_or(|after| m.started_at >= after));
        let Some(run) = review else {
            return self.start_review(tick, ticket, history, pull_request).await;
        };
        match history.status(run) {
            RunStatus::Active => Ok(()),
            RunStatus::Ended(RunEnd::BudgetSpent) if ticket_spent(tick, history) => {
                let reason = "the ticket's budget ran out during the review";
                self.needs_human(
                    tick,
                    ticket,
                    TicketState::Review,
                    Trigger::ReviewerNeedsHuman,
                    reason,
                    Some(&run.run),
                )
                .await
            }
            RunStatus::Ended(
                end @ (RunEnd::Crashed { .. }
                | RunEnd::ToolsUnavailable { .. }
                | RunEnd::Cancelled
                | RunEnd::TimedOut
                | RunEnd::BudgetSpent),
            ) if history.failures_in_a_row(Role::Reviewer) >= tick.plan().attempts.get() => {
                warn!(ticket = %ticket.issue.ticket, run = %run.run, ?end, "the review keeps ending without a verdict");
                self.needs_human(
                    tick,
                    ticket,
                    TicketState::Review,
                    Trigger::ReviewerNeedsHuman,
                    "the review keeps ending without a verdict",
                    Some(&run.run),
                )
                .await
            }
            RunStatus::Interrupted
            | RunStatus::Ended(
                RunEnd::Crashed { .. }
                | RunEnd::ToolsUnavailable { .. }
                | RunEnd::Cancelled
                | RunEnd::ConnectionUnusable
                | RunEnd::TimedOut
                | RunEnd::BudgetSpent,
            ) => self.start_review(tick, ticket, history, pull_request).await,
            RunStatus::Ended(RunEnd::Finished {
                outcome: Outcome::Reviewer(verdict),
            }) => {
                self.verdict(tick, ticket, history, pull_request, run, verdict)
                    .await
            }
            RunStatus::Ended(RunEnd::Finished { outcome }) => {
                warn!(ticket = %ticket.issue.ticket, role = ?outcome.role(), "a reviewer run ended with another role's outcome");
                Ok(())
            }
        }
    }

    async fn start_review(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        pull_request: &PullRequest,
    ) -> Result<(), Error> {
        let grant = match self
            .allot(tick, &ticket.issue.ticket.repo, history, Role::Reviewer)
            .await?
        {
            Ok(grant) => grant,
            Err(NoRun::Wait) => return Ok(()),
            Err(NoRun::Model(trigger, reason)) => {
                return self
                    .needs_human(tick, ticket, TicketState::Review, trigger, &reason, None)
                    .await;
            }
            Err(NoRun::Ticket) => {
                // Before the report, which the step would repeat each time it waits.
                self.turn_auto_merge_off(tick, ticket, Pace::Urgent).await?;
                self.report_ticket_budget(tick, ticket, history).await;
                let reason = format!("{}, before its review", Self::no_budget(history));
                return self
                    .needs_human(
                        tick,
                        ticket,
                        TicketState::Review,
                        Trigger::ReviewerNeedsHuman,
                        &reason,
                        None,
                    )
                    .await;
            }
        };
        // Before the lease opens, which only a run that starts closes.
        let under_review = self
            .under_review(tick, &ticket.issue.ticket, &pull_request.head)
            .await?;
        let (target, mirrors) = self.workspace(tick, &ticket.issue.ticket.repo).await?;
        let run = RunId::generate();
        let charge = tick.plan().charge();
        let budget = grant.budget;
        let model = grant.model.id.0.clone();
        let allotment = self.open(&run, grant).await?;
        let base = target.head.clone();
        let spec = reviewer::spec(
            run.clone(),
            &ticket.issue,
            under_review,
            TargetSpec {
                repo: ticket.issue.ticket.repo.clone(),
                remote: target.remote,
                checkout: base.0.clone(),
                base: base.clone(),
            },
            &mirrors,
            allotment,
            charge.clone(),
        );
        let started = RunStarted {
            ticket: (&ticket.issue.ticket).into(),
            workspace_id: Some(charge.workspace),
            run_id: run.0.clone(),
            role: role_name(Role::Reviewer).to_owned(),
            model,
            base: base.0,
            resumed_session: None,
            profile: charge.profile,
            budget_id: charge.budget,
            title: Some(ticket.issue.title.clone()),
        };
        tick.count_run();
        self.ports
            .runs
            .start(&spec, &started, &tick.snapshot.cause)
            .await?;
        info!(ticket = %ticket.issue.ticket, %run, ?budget, "review asked for");
        Ok(())
    }

    async fn verdict(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        pull_request: &PullRequest,
        run: &Manifest,
        verdict: &Verdict,
    ) -> Result<(), Error> {
        if !self.memory.posted_verdicts.contains(&run.run) {
            let post = Command::PostVerdict {
                pull_request: pull_request.id.clone(),
                run: run.run.clone(),
                verdict: verdict.clone(),
            };
            let id = &ticket.issue.ticket;
            let posted = self.file(tick, id, &post, Pace::Urgent).await?;
            if *verdict == Verdict::Approve {
                // With the verdict rather than after it, which would cost another pass.
                let head = pull_request.head.clone();
                self.file(tick, id, &Command::Changes { head }, Pace::Urgent)
                    .await?;
            }
            if posted.is_none() {
                return Err(Error::Waiting);
            }
            self.memory.posted_verdicts.insert(run.run.clone());
        }
        match verdict {
            Verdict::Approve => {
                self.approved(tick, ticket, history, pull_request, run)
                    .await
            }
            Verdict::RequestChanges { comments } => {
                let back = Loop {
                    from: TicketState::Review,
                    trigger: |allowance| Trigger::ChangesRequested {
                        by: Requester::Reviewer,
                        allowance,
                    },
                    feedback: Feedback::ChangesRequested {
                        comments: comments.clone(),
                        stopped: None,
                    },
                    what: "the reviewer requested changes",
                };
                self.back_to_author(tick, ticket, history, back).await
            }
            Verdict::NeedsHuman { reason } => {
                let reason = format!("the reviewer asks for a person: {reason}");
                self.needs_human(
                    tick,
                    ticket,
                    TicketState::Review,
                    Trigger::ReviewerNeedsHuman,
                    &reason,
                    Some(&run.run),
                )
                .await
            }
        }
    }

    async fn approved(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        pull_request: &PullRequest,
        run: &Manifest,
    ) -> Result<(), Error> {
        let repo = &ticket.issue.ticket.repo;
        let changes = self
            .changes(tick, &ticket.issue.ticket, &pull_request.head, Pace::Urgent)
            .await?;
        if run.reviewed.as_ref() != Some(&changes.head) {
            info!(ticket = %ticket.issue.ticket, run = %run.run, reviewed = ?run.reviewed, head = %changes.head, "the approval is for another head, running CI again");
            return self
                .transition(
                    tick,
                    ticket,
                    TicketState::Review,
                    Trigger::HeadNotReviewed,
                    None,
                )
                .await;
        }
        if pull_request.head != changes.head {
            info!(ticket = %ticket.issue.ticket, observed = %pull_request.head, head = %changes.head, "the CI observed is another head's, waiting for the forge");
            return Ok(());
        }
        let required_check = self.ports.forge.repository(repo).await?.required_check;
        let failing = gates::failing(&gates::Inputs {
            repository: tick.settings(repo),
            workspace_paths: &tick.managed(repo).workspace_paths,
            required_check,
            pull_request,
            changes: &changes,
            budget_spent: ticket_spent(tick, history),
        });
        let auto_merge = failing.is_empty();
        if auto_merge {
            let enable = Command::EnableAutoMerge {
                pull_request: pull_request.id.clone(),
                head: changes.head,
            };
            self.done(tick, &ticket.issue.ticket, enable, Pace::Urgent)
                .await?;
        } else {
            let gates: Vec<_> = failing.iter().map(ToString::to_string).collect();
            info!(ticket = %ticket.issue.ticket, gates = %gates.join("; "), "approved, a person merges");
        }
        self.transition(
            tick,
            ticket,
            TicketState::Review,
            Trigger::Approved { auto_merge },
            Some(&run.run),
        )
        .await
    }

    async fn merging(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) -> Result<(), Error> {
        // On the head the forge showed, before any step that can fail or wait: the publisher
        // reads the branch through git, and the forge can merge while git does not answer.
        if let Some(observed) = &ticket.pull_request
            && observed.state == PullRequestState::Open
            && history.approved_head() != Some(&observed.head)
        {
            // Asked even when it shows as off, as the forge may have been read before it went on;
            // but then without an early pass, or each would call for the next while the day's
            // budget is spent.
            let pace = if observed.auto_merge {
                Pace::Urgent
            } else {
                Pace::Routine
            };
            self.turn_auto_merge_off(tick, ticket, pace).await?;
        }
        let Some(pull_request) = self.pull_request(tick, ticket, history).await? else {
            return Ok(());
        };
        if history.approved_head() != Some(&pull_request.head) {
            info!(ticket = %ticket.issue.ticket, head = %pull_request.head, approved = ?history.approved_head(), "the head is not the one approved, running CI again");
            return self
                .transition(
                    tick,
                    ticket,
                    TicketState::Merging,
                    Trigger::HeadNotReviewed,
                    None,
                )
                .await;
        }
        // A maintainer's request sent the ticket back above. Anyone else's holds the merge, as it
        // does in `review`.
        if !pull_request.change_requests.is_empty() {
            info!(ticket = %ticket.issue.ticket, url = %pull_request.url, "changes were requested since the approval, a person merges");
            return self
                .transition(
                    tick,
                    ticket,
                    TicketState::Merging,
                    Trigger::MergeHeldBack,
                    None,
                )
                .await;
        }
        // Both at once: one after the other, they would take a pass more.
        let id = &ticket.issue.ticket;
        let update = Command::Update {
            pull_request: pull_request.id.clone(),
            head: pull_request.head.clone(),
        };
        let head = pull_request.head.clone();
        self.file(tick, id, &Command::Changes { head }, Pace::Routine)
            .await?;
        let filed = self.file(tick, id, &update, Pace::Routine).await;
        let changes = self
            .changes(tick, id, &pull_request.head, Pace::Routine)
            .await?;
        let managed = tick.managed(&id.repo);
        let sensitive = managed
            .settings
            .sensitive_files(&managed.workspace_paths, &changes.files)
            .first()
            .map(|why| format!("{why}: a person merges it"));
        if let Some(reason) = sensitive {
            return self
                .needs_human(
                    tick,
                    ticket,
                    TicketState::Merging,
                    Trigger::SensitivePathTouched,
                    &reason,
                    None,
                )
                .await;
        }
        // After the paths: an update that fails must not leave auto-merge on over a sensitive one.
        filed?;
        let update = self.update(tick, id, pull_request).await?;
        self.updated(tick, ticket, history, pull_request, update)
            .await
    }

    /// Moves an approved ticket by what bringing its branch up to date did.
    async fn updated(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        pull_request: &PullRequest,
        update: Update,
    ) -> Result<(), Error> {
        match update {
            Update::UpToDate { head } if history.approved_head() == Some(&head) => {
                if !pull_request.auto_merge {
                    warn!(ticket = %ticket.issue.ticket, url = %pull_request.url, "approved and up to date, but auto-merge is off: a person merges");
                }
                Ok(())
            }
            Update::UpToDate { head } => {
                info!(ticket = %ticket.issue.ticket, %head, approved = ?history.approved_head(), "the head is not the one approved, running CI again");
                self.transition(
                    tick,
                    ticket,
                    TicketState::Merging,
                    Trigger::HeadNotReviewed,
                    None,
                )
                .await
            }
            Update::Rebased => {
                self.transition(
                    tick,
                    ticket,
                    TicketState::Merging,
                    Trigger::RebasedCleanly,
                    None,
                )
                .await
            }
            Update::Conflict { files } => {
                let back = Loop {
                    from: TicketState::Merging,
                    trigger: |allowance| Trigger::MergeConflict { allowance },
                    feedback: Feedback::RebaseConflict { files },
                    what: "the change conflicts with the default branch",
                };
                self.back_to_author(tick, ticket, history, back).await
            }
        }
    }

    /// What every state with a pull request checks first: a merge ends the ticket, and a
    /// maintainer's new change request sends it back to its author, a pass after the review it stops
    /// if one is going. `None` once it has moved or waits for that pass.
    async fn pull_request<'t>(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &'t TicketObservation,
        history: &History<'_>,
    ) -> Result<Option<&'t PullRequest>, Error> {
        let state = ticket.issue.state;
        let Some(pull_request) = &ticket.pull_request else {
            warn!(ticket = %ticket.issue.ticket, %state, "the ticket has no pull request");
            return Ok(None);
        };
        match pull_request.state {
            PullRequestState::Open => {}
            PullRequestState::Merged => {
                info!(ticket = %ticket.issue.ticket, url = %pull_request.url, "merged, closing the issue");
                self.ports.forge.close(&ticket.issue.ticket).await?;
                self.transition(tick, ticket, state, Trigger::IssueClosed, None)
                    .await?;
                return Ok(None);
            }
            PullRequestState::Closed => {
                warn!(ticket = %ticket.issue.ticket, url = %pull_request.url, "the pull request was closed without a merge");
                return Ok(None);
            }
        }
        let since = history.last_of(Role::Author).map(|m| m.started_at);
        if let Some(comments) = pull_request.requested_since(since) {
            if !history.going().is_empty() {
                for run in history.going() {
                    info!(ticket = %ticket.issue.ticket, run = %run.run, "a person requested changes, stopping the run going");
                    self.ports.runs.cancel(&run.run).await?;
                }
                return Ok(None);
            }
            let back = Loop {
                from: state,
                trigger: |allowance| Trigger::ChangesRequested {
                    by: Requester::Person,
                    allowance,
                },
                feedback: Feedback::ChangesRequested {
                    comments,
                    stopped: None,
                },
                what: "a person requested changes",
            };
            self.back_to_author(tick, ticket, history, back).await?;
            return Ok(None);
        }
        Ok(Some(pull_request))
    }

    /// Every return to the author is a new attempt, which needs an attempt and budget left.
    async fn back_to_author(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        back: Loop,
    ) -> Result<(), Error> {
        let allowance = history.allowance(tick.plan().per_ticket(), tick.plan().attempts);
        let allotted = match allowance {
            Allowance::Left => Some(
                self.allot(tick, &ticket.issue.ticket.repo, history, Role::Author)
                    .await,
            ),
            Allowance::AttemptsSpent | Allowance::BudgetSpent => None,
        };
        let waits = matches!(allotted, Some(Ok(Err(NoRun::Wait))));
        // The ticket may wait here, for the next day's budget or a store that does not answer:
        // the forge must not merge meanwhile.
        if matches!(back.from, TicketState::Review | TicketState::Merging) {
            let pace = if waits { Pace::Routine } else { Pace::Urgent };
            self.turn_auto_merge_off(tick, ticket, pace).await?;
        }
        let trigger = (back.trigger)(allowance);
        match allowance {
            Allowance::Left => {
                match allotted.transpose()? {
                    // The conflict found is kept, or each pass would publish again to find it.
                    Some(Err(NoRun::Wait)) if back.from == TicketState::Publishing => {
                        return Err(Error::Waiting);
                    }
                    Some(Err(NoRun::Wait)) => return Ok(()),
                    Some(Err(NoRun::Model(trigger, reason))) => {
                        return self
                            .needs_human(tick, ticket, back.from, trigger, &reason, None)
                            .await;
                    }
                    Some(Ok(_) | Err(NoRun::Ticket)) | None => {}
                }
                // Before the label: the next tick would find the ticket in `running` with its
                // last run done, and what sends it back to the author would be lost.
                if let Err(error) = self.workspace(tick, &ticket.issue.ticket.repo).await {
                    if back.from == TicketState::Publishing {
                        warn!(ticket = %ticket.issue.ticket, %error, "cannot read the author's context, trying again");
                        return Err(Error::Waiting);
                    }
                    return Err(error);
                }
                self.transition(tick, ticket, back.from, trigger, None)
                    .await?;
                if back.from != TicketState::Running {
                    Self::occupy_slot(tick, ticket);
                }
                let request = Request::resume(Role::Author, ticket, history, back.feedback);
                self.start_author(tick, ticket, history, request).await
            }
            Allowance::AttemptsSpent => {
                let reason = format!("{}, and no attempt is left", back.what);
                self.needs_human(tick, ticket, back.from, trigger, &reason, None)
                    .await
            }
            Allowance::BudgetSpent => {
                self.report_ticket_budget(tick, ticket, history).await;
                let reason = format!("{}, and {}", back.what, Self::no_budget(history));
                self.needs_human(tick, ticket, back.from, trigger, &reason, None)
                    .await
            }
        }
    }

    async fn ask(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        trigger: Trigger,
        run: &Manifest,
        questions: &[String],
    ) -> Result<(), Error> {
        let since = self
            .ports
            .forge
            .comments(&ticket.issue.ticket, Some(run.started_at))
            .await?;
        self.transition(tick, ticket, ticket.issue.state, trigger, Some(&run.run))
            .await?;
        // Asked already when the run that was to go on from the replies did not start: they still
        // count, from the first question on.
        if comments::find_question(&since, run).is_some() {
            return Ok(());
        }
        self.post_questions(tick, ticket, run, questions).await
    }

    async fn post_questions(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        run: &Manifest,
        questions: &[String],
    ) -> Result<(), Error> {
        let body = comments::question(&ticket.issue.contact().login, questions, &run.run);
        self.ports
            .forge
            .comment(&ticket.issue.ticket, &body)
            .await?;
        let posted = QuestionsPosted {
            ticket: (&ticket.issue.ticket).into(),
            run_id: run.run.0.clone(),
            questions: questions.to_vec(),
        };
        self.log(tick, posted).await;
        Ok(())
    }

    async fn start_spec_check(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        request: Request,
    ) -> Result<(), Error> {
        match self.start_run(tick, ticket, history, request).await? {
            Ok(_) | Err(NoRun::Wait) => Ok(()),
            Err(NoRun::Model(trigger, reason)) => {
                self.needs_human(tick, ticket, TicketState::SpecCheck, trigger, &reason, None)
                    .await
            }
            Err(NoRun::Ticket) => {
                self.budget_spent(tick, ticket, history, TicketState::SpecCheck)
                    .await
            }
        }
    }

    /// Starts an author run of a ticket in `running`.
    async fn start_author(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        request: Request,
    ) -> Result<(), Error> {
        match self.start_run(tick, ticket, history, request).await? {
            Ok(_) | Err(NoRun::Wait) => Ok(()),
            Err(NoRun::Model(trigger, reason)) => {
                self.needs_human(tick, ticket, TicketState::Running, trigger, &reason, None)
                    .await
            }
            Err(NoRun::Ticket) => {
                self.budget_spent(tick, ticket, history, TicketState::Running)
                    .await
            }
        }
    }

    /// Sends a ticket in `spec-check` or `running` to `needs-human`.
    async fn budget_spent(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        from: TicketState,
    ) -> Result<(), Error> {
        self.report_ticket_budget(tick, ticket, history).await;
        let reason = Self::no_budget(history);
        self.needs_human(tick, ticket, from, Trigger::BudgetSpent, reason, None)
            .await
    }

    /// Why the ticket's budget leaves nothing: it is spent, or the ticket ran a model with no
    /// price, a spend no amount can stand for.
    fn no_budget(history: &History<'_>) -> &'static str {
        if history.usage().cost.is_some() {
            "the ticket's budget is spent"
        } else {
            "the ticket's budget cannot count its runs with no price"
        }
    }

    /// Records the spent budget, when every run of the ticket has a price.
    async fn report_ticket_budget(
        &mut self,
        tick: &Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
    ) {
        let Some((spent_usd, limit_usd)) = history.usage().cost.zip(tick.plan().per_ticket())
        else {
            return;
        };
        let exceeded = TicketBudgetExceeded {
            ticket: (&ticket.issue.ticket).into(),
            spending: Spending {
                spent_usd,
                limit_usd,
            },
        };
        self.log(tick, exceeded).await;
    }

    /// Starts a spec-check or author run. An author continues the ticket's branch once it has
    /// published commits; a resumed run continues from its session's base.
    async fn start_run(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        history: &History<'_>,
        request: Request,
    ) -> Result<Result<RunId, NoRun>, Error> {
        let grant = match self
            .allot(tick, &ticket.issue.ticket.repo, history, request.role)
            .await?
        {
            Ok(grant) => grant,
            Err(no) => return Ok(Err(no)),
        };
        let charge = tick.plan().charge();
        let id = &ticket.issue.ticket;
        let (target, mirrors) = self.workspace(tick, &id.repo).await?;
        let continues_branch = request.role == Role::Author && history.published().is_some();
        let previous_base = request
            .resume
            .as_ref()
            .and_then(|_| history.last_of(request.role))
            .map(|m| m.base.clone());
        let (base, checkout) = match previous_base {
            _ if continues_branch => (target.head.clone(), id.branch()),
            Some(base) => (base.clone(), base.0),
            None => (target.head.clone(), target.head.0.clone()),
        };
        let run = RunId::generate();
        let model_id = grant.model.id.0.clone();
        let Allotment { model, budget } = self.open(&run, grant).await?;
        let broker_projects = if request.role == Role::Author {
            let projects = tick.plan().workspace.projects_of(&id.repo);
            projects.map(|project| project.to_string()).collect()
        } else {
            vec![]
        };
        let broker = if broker_projects.is_empty() {
            None
        } else {
            let grant = broker::Grant {
                workspace: charge.workspace,
                projects: broker_projects.clone(),
                ticket: id.clone(),
                run: run.clone(),
                role: request.role,
            };
            Some(self.ports.broker.open(&grant).await?)
        };
        let spec = RunSpec {
            run: run.clone(),
            ticket: id.clone(),
            role: request.role,
            model,
            budget,
            charge: charge.clone(),
            resume: request.resume.clone(),
            workspace: WorkspaceSpec {
                target: TargetSpec {
                    repo: id.repo.clone(),
                    remote: target.remote,
                    base: base.clone(),
                    checkout,
                },
                mirrors,
            },
            input: request.input,
            broker_projects,
            broker,
            tooling: tick.settings(&id.repo).tooling.clone(),
        };
        let started = RunStarted {
            ticket: id.into(),
            workspace_id: Some(charge.workspace),
            run_id: run.0.clone(),
            role: role_name(request.role).to_owned(),
            model: model_id,
            base: base.0,
            resumed_session: request.resume.as_ref().map(|s| s.0.clone()),
            profile: charge.profile,
            budget_id: charge.budget,
            title: Some(ticket.issue.title.clone()),
        };
        tick.count_run();
        self.ports
            .runs
            .start(&spec, &started, &tick.snapshot.cause)
            .await?;
        info!(ticket = %id, %run, role = ?request.role, ?budget, resumed = request.resume.is_some(), "run asked for");
        Ok(Ok(run))
    }

    /// The ticket's repository and the others of its projects.
    async fn workspace(
        &mut self,
        tick: &mut Tick<'_>,
        repo: &RepoRef,
    ) -> Result<(Target, Vec<MirrorSpec>), Error> {
        let (target, mirrors): (Vec<_>, Vec<_>) = self
            .mirrors(tick, repo)
            .await?
            .into_iter()
            .partition(|m| m.repo == *repo);
        let target = target
            .into_iter()
            .next()
            .map(|m| Target {
                remote: m.remote,
                head: m.head,
            })
            .ok_or_else(|| PortError::NotFound(repo.to_string()))?;
        Ok((target, mirrors))
    }

    fn prerequisites(tick: &Tick<'_>, ticket: &TicketObservation) -> Prerequisites {
        let id = &ticket.issue.ticket;
        let workspace = tick.stay(&id.repo).workspace;
        let beside = tick.plan().workspace.beside(&id.repo);
        if let Some(entry) = ticket.issue.unresolved_depends_on.first() {
            return Prerequisites::Unsatisfiable(format!(
                "the dependency {entry} is no issue's address"
            ));
        }
        for dependency in &ticket.dependencies {
            if !tick.directory.manages(workspace, &dependency.ticket.repo) {
                return Prerequisites::Unsatisfiable(format!(
                    "the dependency {} is in a repository the workspace does not manage",
                    dependency.ticket
                ));
            }
            if !beside.contains(&dependency.ticket.repo) {
                return Prerequisites::Unsatisfiable(format!(
                    "the dependency {} is in a repository that shares no project with this one",
                    dependency.ticket
                ));
            }
            if dependency.status == DependencyStatus::NotPlanned {
                return Prerequisites::Unsatisfiable(format!(
                    "the dependency {} was closed as not planned",
                    dependency.ticket
                ));
            }
        }
        let merged = ticket
            .dependencies
            .iter()
            .all(|d| d.status == DependencyStatus::Merged);
        debug!(ticket = %id, merged, "prerequisites");
        if merged {
            Prerequisites::Met
        } else {
            Prerequisites::Unmet
        }
    }

    fn occupy_slot(tick: &mut Tick<'_>, ticket: &TicketObservation) {
        *tick
            .running
            .entry(ticket.issue.ticket.repo.clone())
            .or_default() += 1;
    }

    async fn needs_human(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        from: TicketState,
        trigger: Trigger,
        reason: &str,
        run: Option<&RunId>,
    ) -> Result<(), Error> {
        self.transition(tick, ticket, from, trigger, run).await?;
        // Before the comment, which may fail: no later tick looks at the ticket, and the alert is
        // then all that tells a person.
        let escalated = TicketEscalated {
            ticket: (&ticket.issue.ticket).into(),
            run_id: run.map(|r| r.0.clone()),
            reason: reason.to_owned(),
        };
        self.log(tick, escalated).await;
        self.ports
            .forge
            .comment(&ticket.issue.ticket, &comments::needs_human(reason))
            .await?;
        Ok(())
    }

    async fn turn_auto_merge_off(
        &self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        pace: Pace,
    ) -> Result<(), Error> {
        if let Some(pull_request) = &ticket.pull_request {
            let disable = Command::DisableAutoMerge {
                pull_request: pull_request.id.clone(),
            };
            self.done(tick, &ticket.issue.ticket, disable, pace).await?;
        }
        Ok(())
    }

    /// Moves the ticket's label along the lifecycle, from `from` which may differ from the
    /// state observed when one step makes two moves.
    async fn transition(
        &mut self,
        tick: &mut Tick<'_>,
        ticket: &TicketObservation,
        from: TicketState,
        trigger: Trigger,
        run: Option<&RunId>,
    ) -> Result<(), Error> {
        let id = &ticket.issue.ticket;
        let next = domain::lifecycle::next(from, trigger)?;
        // Before the label: once it has moved, nothing looks at auto-merge again. `review`
        // counts too, a move to `merging` that failed having left auto-merge on.
        if matches!(from, TicketState::Review | TicketState::Merging)
            && matches!(next, Next::To(to) if to != TicketState::Merging)
        {
            self.turn_auto_merge_off(tick, ticket, Pace::Urgent).await?;
        }
        match next {
            Next::To(to) => {
                if to != from {
                    self.ports.forge.set_state(id, to).await?;
                }
                self.memory.entered.insert(id.clone(), (to, tick.now));
                info!(ticket = %id, %from, %to, ?trigger, "moved");
            }
            Next::Untracked => {
                self.memory.entered.remove(id);
                info!(ticket = %id, %from, ?trigger, "no longer tracked");
            }
        }
        let version = self.version(tick, id);
        let moved = TicketMoved::new(id, run, version, from, trigger, next);
        self.log(tick, moved).await;
        Ok(())
    }
}

struct Target {
    remote: domain::run::GitRemote,
    head: CommitId,
}
