//! A ticket's runs since `fournil::ready` was last applied, read from the artifact store: where
//! its latest run of each role stands, and, of the runs its workspace made, what they spent,
//! how many attempts they made, and which session the next run may resume.

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use domain::budget::Usage;
use domain::lifecycle::Allowance;
use domain::outcome::{AuthorOutcome, Outcome, ReviewComment, Role, Verdict};
use domain::repo::RepoRef;
use domain::run::{CommitId, Manifest, RunEnd, RunId, SessionId, Usd};
use domain::workspace::Stay;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus<'a> {
    Active,
    /// Neither alive nor ended: the run died with an earlier fournil.
    Interrupted,
    Ended(&'a RunEnd),
}

#[must_use]
pub fn status<'a>(run: &'a Manifest, active: &BTreeSet<RunId>) -> RunStatus<'a> {
    match &run.end {
        Some(end) => RunStatus::Ended(end),
        None if active.contains(&run.run) => RunStatus::Active,
        None => RunStatus::Interrupted,
    }
}

#[derive(Debug, Clone)]
pub struct History<'a> {
    runs: Vec<&'a Manifest>,
    /// The runs of `runs` the workspace that holds the repository now made.
    own: Vec<&'a Manifest>,
    /// The runs of the ticket still going, those started before its last `ready` included.
    going: Vec<&'a Manifest>,
    active: &'a BTreeSet<RunId>,
    reach: Reach,
}

/// What the ticket's next run may read: the repositories that share a project with its own, and
/// the projects whose messages it receives.
#[derive(Debug, Clone, Default)]
pub struct Reach {
    pub repositories: BTreeSet<RepoRef>,
    pub projects: BTreeSet<String>,
}

impl Reach {
    /// Whether `run` could read nothing beyond it.
    fn covers(&self, run: &Manifest) -> bool {
        run.mirrors
            .iter()
            .all(|mirror| self.repositories.contains(&mirror.repo))
            && run
                .broker_projects
                .iter()
                .all(|project| self.projects.contains(project))
    }
}

impl<'a> History<'a> {
    /// The runs started at or after `ready_at`: setting `ready` starts a ticket from scratch.
    /// Of those, the ones made under `stay` are counted and resumed.
    #[must_use]
    pub fn new(
        manifests: &'a [Manifest],
        ready_at: Option<jiff::Timestamp>,
        stay: Stay,
        active: &'a BTreeSet<RunId>,
        reach: Reach,
    ) -> Self {
        let mut runs: Vec<_> = manifests
            .iter()
            .filter(|m| ready_at.is_none_or(|at| m.started_at >= at))
            .collect();
        runs.sort_by_key(|m| m.started_at);
        let own = runs.iter().copied().filter(|m| made_in(m, stay)).collect();
        let going = manifests
            .iter()
            .filter(|m| status(m, active) == RunStatus::Active)
            .collect();
        Self {
            runs,
            own,
            going,
            active,
            reach,
        }
    }

    /// The session the next run of `role` continues: its latest run's, unless another workspace
    /// made that run, or it could read what the next one may not: a session carries it over.
    #[must_use]
    pub fn session_of(&self, role: Role) -> Option<&'a SessionId> {
        self.last_of(role)
            .filter(|m| self.own.iter().any(|own| own.run == m.run))
            .filter(|m| self.reach.covers(m))
            .and_then(|m| m.session.as_ref())
    }

    /// The latest run of `role`, when the workspace made it and it leaves no session to continue:
    /// it recorded none, or it could read what the next one may not.
    #[must_use]
    pub fn without_session(&self, role: Role) -> Option<&'a Manifest> {
        self.last_of(role)
            .filter(|m| self.own.iter().any(|own| own.run == m.run))
            .filter(|m| m.session.is_none() || !self.reach.covers(m))
    }

    #[must_use]
    pub fn status(&self, run: &'a Manifest) -> RunStatus<'a> {
        status(run, self.active)
    }

    /// The runs of the ticket still going, whichever role and whichever `ready` started them.
    #[must_use]
    pub fn going(&self) -> &[&'a Manifest] {
        &self.going
    }

    #[must_use]
    pub fn last(&self) -> Option<&'a Manifest> {
        self.runs.last().copied()
    }

    /// The latest run of `role`. Only a review of the workspace's own counts: another chose the
    /// model that approved, and its approval would merge with this one's credential.
    #[must_use]
    pub fn last_of(&self, role: Role) -> Option<&'a Manifest> {
        let runs = match role {
            Role::Reviewer => &self.own,
            Role::SpecCheck | Role::Author => &self.runs,
        };
        runs.iter().rev().find(|m| m.role == role).copied()
    }

    /// The commit the latest review approved. CI passed on that commit too: a ticket
    /// enters `merging` only when it is the head whose CI the gates checked.
    #[must_use]
    pub fn approved_head(&self) -> Option<&'a CommitId> {
        let review = self.last_of(Role::Reviewer)?;
        match &review.end {
            Some(RunEnd::Finished {
                outcome: Outcome::Reviewer(Verdict::Approve),
            }) => review.reviewed.as_ref(),
            _ => None,
        }
    }

    /// The latest author run that ended with an answer to what it was asked: its work, or word
    /// that there is none to do. One that asks a question or blames the CI has yet to do it.
    #[must_use]
    pub fn answered(&self) -> Option<&'a Manifest> {
        self.runs
            .iter()
            .rev()
            .find(|m| m.role == Role::Author && answers(m.end.as_ref()))
            .copied()
    }

    /// What the latest review asked of the author, when no author run answered it since.
    #[must_use]
    pub fn unanswered_review(&self) -> Option<&'a [ReviewComment]> {
        self.requests_since(self.answered())
    }

    /// What the latest review asked of the author, when no author run started since.
    #[must_use]
    pub fn unstarted_review(&self) -> Option<&'a [ReviewComment]> {
        self.requests_since(self.last_of(Role::Author))
    }

    /// What the latest review asked of the author, unless `author` started after it.
    fn requests_since(&self, author: Option<&Manifest>) -> Option<&'a [ReviewComment]> {
        let review = self.last_of(Role::Reviewer)?;
        if author.is_some_and(|author| author.started_at > review.started_at) {
            return None;
        }
        match &review.end {
            Some(RunEnd::Finished {
                outcome: Outcome::Reviewer(Verdict::RequestChanges { comments }),
            }) => Some(comments),
            _ => None,
        }
    }

    /// The latest author run that produced commits: what the publisher pushes.
    #[must_use]
    pub fn published(&self) -> Option<&'a Manifest> {
        self.runs
            .iter()
            .rev()
            .find(|m| m.role == Role::Author && m.bundle.is_some())
            .copied()
    }

    /// How many of the latest runs, all of `role`, ended with no outcome: crashed, or stopped by
    /// their budget or their time. A run that died with an earlier fournil, or that lost its connection, neither
    /// counts nor ends the row.
    #[must_use]
    pub fn failures_in_a_row(&self, role: Role) -> u32 {
        let failures = self
            .own
            .iter()
            .rev()
            .take_while(|m| m.role == role)
            .filter_map(|m| m.end.as_ref())
            .filter(|end| !matches!(end, RunEnd::ConnectionUnusable))
            .take_while(|end| {
                matches!(
                    end,
                    RunEnd::Crashed { .. }
                        | RunEnd::ToolsUnavailable { .. }
                        | RunEnd::Cancelled
                        | RunEnd::TimedOut
                        | RunEnd::BudgetSpent
                )
            })
            .count();
        u32::try_from(failures).unwrap_or(u32::MAX)
    }

    /// What every run of the ticket in its workspace used, whichever role.
    #[must_use]
    pub fn usage(&self) -> Usage {
        self.own.iter().map(|m| m.usage).sum()
    }

    /// An author run is a new attempt when it follows nothing, or follows an author run that
    /// ended with commits, a failure or out of time. Resuming after answers or after a crash of fournil is
    /// the same attempt.
    #[must_use]
    pub fn attempts(&self) -> u32 {
        let mut attempts = 0;
        let mut previous: Option<&Manifest> = None;
        for run in self.own.iter().filter(|m| m.role == Role::Author) {
            if previous.is_none_or(|p| ends_an_attempt(p.end.as_ref())) {
                attempts += 1;
            }
            previous = Some(run);
        }
        attempts
    }

    /// What is left for one more attempt. Under an amount per ticket, a spend with no price
    /// leaves nothing.
    #[must_use]
    pub fn allowance(&self, per_ticket: Option<Usd>, attempts: NonZeroU32) -> Allowance {
        if self.usage().spends(per_ticket) {
            Allowance::BudgetSpent
        } else if self.attempts() >= attempts.get() {
            Allowance::AttemptsSpent
        } else {
            Allowance::Left
        }
    }
}

/// Whether the workspace of `stay` made `run`: the one it is charged to, or for a run charged to
/// none, the one whose stay it started in.
fn made_in(run: &Manifest, stay: Stay) -> bool {
    match &run.charge {
        Some(charge) => charge.workspace == stay.workspace,
        None => run.started_at >= stay.since,
    }
}

fn answers(end: Option<&RunEnd>) -> bool {
    matches!(
        end,
        Some(RunEnd::Finished {
            outcome: Outcome::Author(outcome),
        }) if matches!(
            outcome,
            AuthorOutcome::Done { .. } | AuthorOutcome::NothingToDo { .. }
        )
    )
}

fn ends_an_attempt(end: Option<&RunEnd>) -> bool {
    matches!(
        end,
        Some(
            RunEnd::Finished {
                outcome: Outcome::Author(
                    AuthorOutcome::Done { .. }
                        | AuthorOutcome::Failed { .. }
                        | AuthorOutcome::Flaky { .. },
                ),
            } | RunEnd::Crashed { .. }
                | RunEnd::TimedOut
                | RunEnd::ToolsUnavailable { .. },
        )
    )
}

#[cfg(test)]
mod tests {
    use domain::budget::Tokens;
    use domain::outcome::Outcome;
    use domain::repo::RepoRef;
    use domain::run::{Charge, Model};
    use domain::ticket::{IssueNumber, TicketId};

    use uuid::Uuid;

    use super::*;

    fn at(hour: i8) -> jiff::Timestamp {
        jiff::civil::date(2026, 12, 13)
            .at(hour, 0, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
    }

    fn run(id: &str, role: Role, hour: i8, end: Option<RunEnd>, cost: f64) -> Manifest {
        Manifest {
            run: RunId(id.into()),
            ticket: TicketId {
                repo: RepoRef::new("github.com", "acme/shop"),
                issue: IssueNumber(1),
            },
            role,
            charge: None,
            model: Model("m".into()),
            base: CommitId("base".into()),
            mirrors: vec![],
            session: None,
            usage: Usage {
                tokens: Tokens(0),
                cost: Some(Usd(cost)),
            },
            started_at: at(hour),
            ended_at: None,
            end,
            bundle: None,
            reviewed: None,
            broker_projects: Vec::new(),
        }
    }

    fn ours() -> Uuid {
        Uuid::from_u128(0xac)
    }

    /// The workspace `ours`, holding the repository since ever.
    fn ever() -> Stay {
        Stay {
            workspace: ours(),
            since: jiff::Timestamp::MIN,
        }
    }

    /// `run`, charged to `workspace`.
    fn charged(workspace: u128, run: Manifest) -> Manifest {
        Manifest {
            charge: Some(Charge {
                workspace: Uuid::from_u128(workspace),
                profile: None,
                budget: None,
            }),
            ..run
        }
    }

    fn author(outcome: AuthorOutcome) -> RunEnd {
        RunEnd::Finished {
            outcome: Outcome::Author(outcome),
        }
    }

    fn failed() -> RunEnd {
        author(AuthorOutcome::Failed { reason: "x".into() })
    }

    fn done() -> RunEnd {
        author(AuthorOutcome::Done {
            summary: "x".into(),
        })
    }

    fn questions() -> RunEnd {
        author(AuthorOutcome::NeedsInput { questions: vec![] })
    }

    fn attempts(count: u32) -> NonZeroU32 {
        NonZeroU32::new(count).unwrap()
    }

    #[test]
    fn forgets_the_runs_before_ready_was_last_set() {
        let manifests = [
            run("old", Role::Author, 8, Some(failed()), 5.0),
            run("new", Role::SpecCheck, 10, None, 1.0),
        ];
        let active = BTreeSet::new();

        let history = History::new(&manifests, Some(at(9)), ever(), &active, Reach::default());

        assert_eq!(history.last().map(|m| m.run.0.as_str()), Some("new"));
        assert_eq!(history.usage().cost, Some(Usd(1.0)));
    }

    #[test]
    fn counts_no_attempt_for_a_run_that_lost_its_connection() {
        let lost = || Some(RunEnd::ConnectionUnusable);
        let manifests = [
            run("a1", Role::Author, 9, lost(), 0.0),
            run("a2", Role::Author, 10, lost(), 0.0),
            run("a3", Role::Author, 11, None, 0.0),
        ];
        let active = BTreeSet::new();

        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        assert_eq!(history.attempts(), 1);
        assert_eq!(history.failures_in_a_row(Role::Author), 0);
    }

    #[test]
    fn counts_an_attempt_for_each_run_stopped_past_its_time() {
        let manifests = [
            run("a1", Role::Author, 9, Some(RunEnd::TimedOut), 0.0),
            run("a2", Role::Author, 10, Some(RunEnd::TimedOut), 0.0),
        ];
        let active = BTreeSet::new();

        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        assert_eq!(history.attempts(), 2);
        assert_eq!(history.failures_in_a_row(Role::Author), 2);
    }

    #[test]
    fn tells_a_live_run_from_one_that_died_with_fournil() {
        let manifests = [
            run("live", Role::Author, 10, None, 0.0),
            run("dead", Role::Author, 11, None, 0.0),
            run("ended", Role::Author, 12, Some(failed()), 0.0),
        ];
        let active = BTreeSet::from([RunId("live".into())]);
        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        let statuses = manifests.each_ref().map(|m| history.status(m));

        assert_eq!(
            statuses,
            [
                RunStatus::Active,
                RunStatus::Interrupted,
                RunStatus::Ended(manifests[2].end.as_ref().unwrap()),
            ]
        );
    }

    #[test]
    fn counts_a_new_attempt_after_commits_or_a_failure_but_not_after_answers_or_a_crash_of_fournil()
    {
        let manifests = [
            run("spec", Role::SpecCheck, 8, None, 0.0),
            run("a1", Role::Author, 9, Some(questions()), 0.0),
            run("a1-answered", Role::Author, 10, None, 0.0),
            run("a1-resumed", Role::Author, 11, Some(done()), 0.0),
            run("review", Role::Reviewer, 12, None, 0.0),
            run("a2", Role::Author, 13, Some(failed()), 0.0),
            run("a3", Role::Author, 14, None, 0.0),
        ];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        let attempts = history.attempts();

        assert_eq!(attempts, 3);
    }

    #[test]
    fn has_an_attempt_left_until_the_limit_is_reached() {
        let manifests = [
            run("a1", Role::Author, 9, Some(failed()), 1.0),
            run("a2", Role::Author, 10, Some(failed()), 1.0),
        ];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        let allowances = [3, 2].map(|n| history.allowance(Some(Usd(10.0)), attempts(n)));

        assert_eq!(allowances, [Allowance::Left, Allowance::AttemptsSpent]);
    }

    #[test]
    fn has_nothing_left_once_every_role_together_spent_the_budget() {
        let manifests = [
            run("spec", Role::SpecCheck, 8, None, 1.0),
            run("a1", Role::Author, 9, Some(done()), 6.0),
            run("review", Role::Reviewer, 10, None, 3.0),
        ];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        let allowance = history.allowance(Some(Usd(10.0)), attempts(3));

        assert_eq!(allowance, Allowance::BudgetSpent);
    }

    #[test]
    fn has_nothing_left_of_an_amount_per_ticket_once_a_run_has_no_price() {
        let mut unpriced = run("a1", Role::Author, 9, Some(failed()), 0.0);
        unpriced.usage.cost = None;
        let manifests = [unpriced];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        let allowances =
            [Some(Usd(10.0)), None].map(|amount| history.allowance(amount, attempts(3)));

        assert_eq!(allowances, [Allowance::BudgetSpent, Allowance::Left]);
    }

    #[test]
    fn counts_the_latest_runs_with_no_outcome_past_those_that_died_with_fournil() {
        let engine_died = || Some(RunEnd::Crashed { reason: "x".into() });
        let manifests = [
            run("r1", Role::Reviewer, 8, engine_died(), 0.0),
            run("a1", Role::Author, 9, Some(done()), 0.0),
            run("r2", Role::Reviewer, 10, engine_died(), 0.0),
            run("r3", Role::Reviewer, 11, None, 0.0),
            run("r4", Role::Reviewer, 12, Some(RunEnd::Cancelled), 0.0),
            run("r5", Role::Reviewer, 13, Some(RunEnd::BudgetSpent), 0.0),
        ];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        let failures = history.failures_in_a_row(Role::Reviewer);

        assert_eq!(failures, 3);
    }

    #[test]
    fn finds_the_latest_author_run_that_produced_commits() {
        let mut first = run("a1", Role::Author, 9, Some(done()), 0.0);
        first.bundle = Some(domain::run::Bundle {
            base: CommitId("base".into()),
            tip: CommitId("tip".into()),
        });
        let manifests = [first, run("a2", Role::Author, 10, Some(failed()), 0.0)];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        let published = history.published();

        assert_eq!(published.map(|m| m.run.0.as_str()), Some("a1"));
    }

    #[test]
    fn counts_no_attempt_another_workspace_made() {
        let manifests = [
            charged(0xbe, run("a1", Role::Author, 9, Some(failed()), 4.0)),
            charged(0xbe, run("a2", Role::Author, 10, Some(failed()), 4.0)),
            charged(0xac, run("a3", Role::Author, 11, Some(failed()), 1.0)),
        ];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        let counted = (history.attempts(), history.usage().cost);

        assert_eq!(counted, (1, Some(Usd(1.0))));
    }

    #[test]
    fn resumes_no_session_another_workspace_made() {
        let mut theirs = charged(0xbe, run("a1", Role::Author, 9, Some(questions()), 0.0));
        theirs.session = Some(SessionId("s1".into()));
        let manifests = [theirs];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active, Reach::default());

        let session = history.session_of(Role::Author);

        assert_eq!(session, None);
    }

    #[test]
    fn resumes_no_session_that_read_the_messages_of_a_project_left_since() {
        let mut before = charged(0xac, run("a1", Role::Author, 9, Some(questions()), 0.0));
        before.session = Some(SessionId("s1".into()));
        before.broker_projects = vec!["left".into(), "kept".into()];
        let manifests = [before];
        let active = BTreeSet::new();
        let reach = Reach {
            projects: ["kept".to_owned()].into(),
            ..Reach::default()
        };
        let history = History::new(&manifests, None, ever(), &active, reach);

        let session = history.session_of(Role::Author);

        assert_eq!(session, None);
    }

    #[test]
    fn counts_a_run_charged_to_no_workspace_only_from_the_stay_on() {
        let manifests = [
            run("a1", Role::Author, 9, Some(failed()), 4.0),
            run("a2", Role::Author, 11, Some(failed()), 1.0),
        ];
        let stay = Stay {
            since: at(10),
            ..ever()
        };
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, stay, &active, Reach::default());

        let spent = history.usage().cost;

        assert_eq!(spent, Some(Usd(1.0)));
    }
}
