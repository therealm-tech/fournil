//! A ticket's runs since `fournil::ready` was last applied, read from the artifact store: what
//! it spent, how many attempts it made, and where its latest run of each role stands.

use std::collections::BTreeSet;

use domain::config::Budgets;
use domain::lifecycle::Allowance;
use domain::outcome::{AuthorOutcome, Outcome, Role};
use domain::run::{Manifest, RunEnd, RunId, Usd};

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
    active: &'a BTreeSet<RunId>,
}

impl<'a> History<'a> {
    /// The runs started at or after `ready_at`: setting `ready` starts a ticket from scratch.
    #[must_use]
    pub fn new(
        manifests: &'a [Manifest],
        ready_at: Option<jiff::Timestamp>,
        active: &'a BTreeSet<RunId>,
    ) -> Self {
        let mut runs: Vec<_> = manifests
            .iter()
            .filter(|m| ready_at.is_none_or(|at| m.started_at >= at))
            .collect();
        runs.sort_by_key(|m| m.started_at);
        Self { runs, active }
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
            .runs
            .iter()
            .rev()
            .filter(|m| m.role == role)
            .take_while(|m| matches!(m.end, Some(RunEnd::Crashed { .. })))
            .count();
        u32::try_from(crashes).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn spent(&self) -> Usd {
        self.runs.iter().map(|m| m.cost).sum()
    }

    /// An author run is a new attempt when it follows nothing, or follows an author run that
    /// ended with commits or a failure. Resuming after answers or after a crash of fournil is
    /// the same attempt.
    #[must_use]
    pub fn attempts(&self) -> u32 {
        let mut attempts = 0;
        let mut previous: Option<&Manifest> = None;
        for run in self.runs.iter().filter(|m| m.role == Role::Author) {
            if previous.is_none_or(|p| ends_an_attempt(p.end.as_ref())) {
                attempts += 1;
            }
            previous = Some(run);
        }
        attempts
    }

    /// What is left for one more attempt.
    #[must_use]
    pub fn allowance(&self, budgets: &Budgets) -> Allowance {
        if self.spent() >= budgets.per_ticket {
            Allowance::BudgetSpent
        } else if self.attempts() >= budgets.attempts.get() {
            Allowance::AttemptsSpent
        } else {
            Allowance::Left
        }
    }

    /// What is left of the ticket's budget.
    #[must_use]
    pub fn remaining(&self, budgets: &Budgets) -> Usd {
        budgets.per_ticket - self.spent()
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

    use domain::outcome::Outcome;
    use domain::repo::RepoRef;
    use domain::run::{CommitId, Model};
    use domain::ticket::{IssueNumber, TicketId};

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
                repo: RepoRef::new("github", "acme/shop"),
                issue: IssueNumber(1),
            },
            role,
            milestone: Some("1.2.0".into()),
            model: Model("m".into()),
            base: CommitId("base".into()),
            mirrors: vec![],
            session: None,
            cost: Usd(cost),
            started_at: at(hour),
            ended_at: None,
            end,
            bundle: None,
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

    fn budgets(per_ticket: f64, attempts: u32) -> Budgets {
        Budgets {
            per_ticket: Usd(per_ticket),
            per_release: Usd(5.0),
            attempts: NonZeroU32::new(attempts).unwrap(),
            daily: None,
            per_milestone: None,
        }
    }

    #[test]
    fn forgets_the_runs_before_ready_was_last_set() {
        let manifests = [
            run("old", Role::Author, 8, Some(failed()), 5.0),
            run("new", Role::SpecCheck, 10, None, 1.0),
        ];
        let active = BTreeSet::new();

        let history = History::new(&manifests, Some(at(9)), &active);

        assert_eq!(history.last().map(|m| m.run.0.as_str()), Some("new"));
        assert_eq!(history.spent(), Usd(1.0));
    }

    #[test]
    fn tells_a_live_run_from_one_that_died_with_fournil() {
        let manifests = [
            run("live", Role::Author, 10, None, 0.0),
            run("dead", Role::Author, 11, None, 0.0),
            run("ended", Role::Author, 12, Some(failed()), 0.0),
        ];
        let active = BTreeSet::from([RunId("live".into())]);
        let history = History::new(&manifests, None, &active);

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
        let history = History::new(&manifests, None, &active);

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
        let history = History::new(&manifests, None, &active);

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
        let history = History::new(&manifests, None, &active);

        let allowance = history.allowance(&budgets(10.0, 3));

        assert_eq!(allowance, Allowance::BudgetSpent);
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
        let history = History::new(&manifests, None, &active);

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
        let history = History::new(&manifests, None, &active);

        let published = history.published();

        assert_eq!(published.map(|m| m.run.0.as_str()), Some("a1"));
    }
}
