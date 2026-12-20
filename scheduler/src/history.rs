//! A ticket's runs since `fournil::ready` was last applied, read from the artifact store: where
//! its latest run of each role stands, and, of the runs its workspace made, what they spent,
//! how many attempts they made, and which session the next run may resume.

use std::collections::BTreeSet;

use domain::budget::{Amount, Budget, Usage};
use domain::lifecycle::Allowance;
use domain::outcome::{AuthorOutcome, Outcome, Role};
use domain::run::{Manifest, RunEnd, RunId, SessionId};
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
    active: &'a BTreeSet<RunId>,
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
    ) -> Self {
        let mut runs: Vec<_> = manifests
            .iter()
            .filter(|m| ready_at.is_none_or(|at| m.started_at >= at))
            .collect();
        runs.sort_by_key(|m| m.started_at);
        let own = runs.iter().copied().filter(|m| made_in(m, stay)).collect();
        Self { runs, own, active }
    }

    /// The session the next run of `role` continues: its latest run's, unless another workspace
    /// made that run.
    #[must_use]
    pub fn session_of(&self, role: Role) -> Option<&'a SessionId> {
        self.last_of(role)
            .filter(|m| self.own.iter().any(|own| own.run == m.run))
            .and_then(|m| m.session.as_ref())
    }

    #[must_use]
    pub fn status(&self, run: &'a Manifest) -> RunStatus<'a> {
        status(run, self.active)
    }

    #[must_use]
    pub fn last(&self) -> Option<&'a Manifest> {
        self.runs.last().copied()
    }

    #[must_use]
    pub fn last_of(&self, role: Role) -> Option<&'a Manifest> {
        self.runs.iter().rev().find(|m| m.role == role).copied()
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

    /// How many runs of `role` in a row, the latest included, the engine ended with no
    /// outcome.
    #[must_use]
    pub fn crashes_in_a_row(&self, role: Role) -> u32 {
        let crashes = self
            .own
            .iter()
            .rev()
            .filter(|m| m.role == role)
            .take_while(|m| matches!(m.end, Some(RunEnd::Crashed { .. })))
            .count();
        u32::try_from(crashes).unwrap_or(u32::MAX)
    }

    /// What every run of the ticket in its workspace used, whichever role.
    #[must_use]
    pub fn usage(&self) -> Usage {
        self.own.iter().map(|m| m.usage).sum()
    }

    /// An author run is a new attempt when it follows nothing, or follows an author run that
    /// ended with commits or a failure. Resuming after answers or after a crash of fournil is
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

    /// What is left for one more attempt. A spend the budget's unit cannot count leaves
    /// nothing.
    #[must_use]
    pub fn allowance(&self, budget: &Budget) -> Allowance {
        if self.usage().spends(budget.per_ticket) {
            Allowance::BudgetSpent
        } else if self.attempts() >= budget.attempts.get() {
            Allowance::AttemptsSpent
        } else {
            Allowance::Left
        }
    }

    /// What is left of the ticket's budget, `None` when its unit cannot count what the ticket
    /// spent: tokens before, dollars now, and a run with no price among them.
    #[must_use]
    pub fn remaining(&self, budget: &Budget) -> Option<Amount> {
        self.usage()
            .in_unit(budget.unit)
            .map(|spent| budget.per_ticket.minus(spent))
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
            } | RunEnd::Crashed { .. },
        )
    )
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use domain::budget::{Tokens, Unit};
    use domain::outcome::Outcome;
    use domain::repo::RepoRef;
    use domain::run::{Charge, CommitId, Model, Usd};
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
        priced(
            id,
            role,
            hour,
            end,
            Usage {
                tokens: Tokens(0),
                cost: Some(Usd(cost)),
            },
        )
    }

    fn priced(id: &str, role: Role, hour: i8, end: Option<RunEnd>, usage: Usage) -> Manifest {
        Manifest {
            run: RunId(id.into()),
            ticket: TicketId {
                repo: RepoRef::new("github", "acme/shop"),
                issue: IssueNumber(1),
            },
            role,
            milestone: Some("1.2.0".into()),
            charge: None,
            model: Model("m".into()),
            base: CommitId("base".into()),
            mirrors: vec![],
            session: None,
            usage,
            started_at: at(hour),
            ended_at: None,
            end,
            bundle: None,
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

    fn budgets(per_ticket: f64, attempts: u32) -> Budget {
        Budget {
            unit: Unit::Usd,
            per_ticket: Amount::Usd(Usd(per_ticket)),
            attempts: NonZeroU32::new(attempts).unwrap(),
            daily: None,
            per_milestone: None,
        }
    }

    fn tokens(per_ticket: u64) -> Budget {
        Budget {
            unit: Unit::Tokens,
            per_ticket: Amount::Tokens(Tokens(per_ticket)),
            ..budgets(0.0, 3)
        }
    }

    fn unpriced(id: &str, hour: i8, tokens: u64) -> Manifest {
        priced(
            id,
            Role::Author,
            hour,
            Some(failed()),
            Usage {
                tokens: Tokens(tokens),
                cost: None,
            },
        )
    }

    #[test]
    fn forgets_the_runs_before_ready_was_last_set() {
        let manifests = [
            run("old", Role::Author, 8, Some(failed()), 5.0),
            run("new", Role::SpecCheck, 10, None, 1.0),
        ];
        let active = BTreeSet::new();

        let history = History::new(&manifests, Some(at(9)), ever(), &active);

        assert_eq!(history.last().map(|m| m.run.0.as_str()), Some("new"));
        assert_eq!(history.usage().cost, Some(Usd(1.0)));
    }

    #[test]
    fn tells_a_live_run_from_one_that_died_with_fournil() {
        let manifests = [
            run("live", Role::Author, 10, None, 0.0),
            run("dead", Role::Author, 11, None, 0.0),
            run("ended", Role::Author, 12, Some(failed()), 0.0),
        ];
        let active = BTreeSet::from([RunId("live".into())]);
        let history = History::new(&manifests, None, ever(), &active);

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
        let history = History::new(&manifests, None, ever(), &active);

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
        let history = History::new(&manifests, None, ever(), &active);

        let allowances = [budgets(10.0, 3), budgets(10.0, 2)].map(|b| history.allowance(&b));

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
        let history = History::new(&manifests, None, ever(), &active);

        let allowance = history.allowance(&budgets(10.0, 3));

        assert_eq!(allowance, Allowance::BudgetSpent);
    }

    #[test]
    fn has_nothing_left_once_the_runs_spent_a_token_budget() {
        let manifests = [unpriced("a1", 9, 600), unpriced("a2", 10, 400)];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active);

        let allowance = history.allowance(&tokens(1000));

        assert_eq!(allowance, Allowance::BudgetSpent);
    }

    #[test]
    fn counts_runs_paid_in_dollars_in_tokens_once_the_budget_counts_tokens() {
        let manifests = [priced(
            "a1",
            Role::Author,
            9,
            Some(failed()),
            Usage {
                tokens: Tokens(400),
                cost: Some(Usd(3.0)),
            },
        )];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active);

        let remaining = history.remaining(&tokens(1000));

        assert_eq!(remaining, Some(Amount::Tokens(Tokens(600))));
    }

    #[test]
    fn cannot_count_in_dollars_a_run_with_no_price() {
        let manifests = [unpriced("a1", 9, 400)];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active);

        let remaining = history.remaining(&budgets(10.0, 3));

        assert_eq!(remaining, None);
    }

    #[test]
    fn counts_the_crashes_of_a_role_since_its_last_outcome() {
        let engine_died = || Some(RunEnd::Crashed { reason: "x".into() });
        let manifests = [
            run("s1", Role::SpecCheck, 8, engine_died(), 0.0),
            run("s2", Role::SpecCheck, 9, None, 0.0),
            run("s3", Role::SpecCheck, 10, engine_died(), 0.0),
            run("a1", Role::Author, 11, Some(failed()), 0.0),
            run("s4", Role::SpecCheck, 12, engine_died(), 0.0),
        ];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active);

        let crashes = history.crashes_in_a_row(Role::SpecCheck);

        assert_eq!(crashes, 2);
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
        let history = History::new(&manifests, None, ever(), &active);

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
        let history = History::new(&manifests, None, ever(), &active);

        let counted = (history.attempts(), history.usage().cost);

        assert_eq!(counted, (1, Some(Usd(1.0))));
    }

    #[test]
    fn resumes_no_session_another_workspace_made() {
        let mut theirs = charged(0xbe, run("a1", Role::Author, 9, Some(questions()), 0.0));
        theirs.session = Some(SessionId("s1".into()));
        let manifests = [theirs];
        let active = BTreeSet::new();
        let history = History::new(&manifests, None, ever(), &active);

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
        let history = History::new(&manifests, None, stay, &active);

        let spent = history.usage().cost;

        assert_eq!(spent, Some(Usd(1.0)));
    }
}
