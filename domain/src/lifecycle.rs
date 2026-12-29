use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ticket::TicketState;

/// What is left for one more attempt at a ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Allowance {
    Left,
    AttemptsSpent,
    BudgetSpent,
}

/// Whose question a reply in `waiting-user` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asker {
    SpecCheck,
    Author,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Requester {
    Reviewer,
    Person,
}

/// Something that happened to a ticket, observed on the forge or decided by the scheduler.
///
/// A trigger that sends a ticket back to its author carries the [`Allowance`] left: with none,
/// the ticket goes to `needs-human` instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "trigger", rename_all = "snake_case")]
pub enum Trigger {
    /// A maintainer set `fournil::ready`: the ticket starts again from scratch.
    MarkedReady,
    /// A person removed the `fournil::*` label: the ticket is cancelled.
    Unlabelled,
    IssueClosed,

    SpecCheckStarted,
    SpecQuestions,
    SpecPassed {
        prerequisites_met: bool,
    },
    PrerequisitesMet,
    /// A dependency was closed as not planned, or points outside the ticket's project.
    DependencyUnsatisfiable,
    SlotFree,
    TrustedReply {
        to: Asker,
    },

    AuthorQuestions,
    AuthorDone,
    NothingToDo,
    AuthorFlaky,
    AuthorFailed {
        allowance: Allowance,
    },
    /// The run spent the ticket's budget before it ended.
    BudgetSpent,
    /// The spec check keeps ending without an outcome.
    SpecCheckFailed,

    PullRequestOpened,
    RebaseConflict {
        allowance: Allowance,
    },

    CiGreen,
    CiRed {
        allowance: Allowance,
    },
    CiTimedOut,

    ChangesRequested {
        by: Requester,
        allowance: Allowance,
    },
    /// `auto_merge` is on only when every gate passes.
    Approved {
        auto_merge: bool,
    },
    ReviewerNeedsHuman,

    RebasedCleanly,
    /// The pull request's head is not the commit its review approved.
    HeadNotReviewed,
    MergeConflict {
        allowance: Allowance,
    },
    SensitivePathTouched,
    /// Someone below maintainer requested changes once auto-merge was on.
    MergeHeldBack,

    /// Two `fournil::profile::*` labels a maintainer applied, before a run.
    ProfileLabelsConflict,
    /// A `fournil::profile::*` label naming no profile of the workspace, before a run.
    UnknownProfile,
    /// The credential of the run's provider cannot be opened, or the provider is gone.
    ModelUnavailable,
    /// The run's model has no price, and it runs under a budget.
    ModelUnpriced,
    /// Someone below maintainer changed the issue's title or body after `ready`.
    IssueEdited,
}

impl Trigger {
    /// Whether the trigger sends a ticket to `needs-human` from any other state: the workspace's
    /// settings keep a run from starting, or its issue is not the one a maintainer read.
    #[must_use]
    pub fn stops_from_any_state(self) -> bool {
        matches!(
            self,
            Self::ProfileLabelsConflict
                | Self::UnknownProfile
                | Self::ModelUnavailable
                | Self::ModelUnpriced
                | Self::IssueEdited
        )
    }
}

/// Where a ticket goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "next", content = "state", rename_all = "snake_case")]
pub enum Next {
    To(TicketState),
    /// Out of fournil's hands: the label is gone or the issue is closed.
    Untracked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("no transition from {state} on {trigger:?}")]
pub struct InvalidTransition {
    pub state: TicketState,
    pub trigger: Trigger,
}

fn back_to_author(allowance: Allowance) -> Next {
    match allowance {
        Allowance::Left => Next::To(TicketState::Running),
        Allowance::AttemptsSpent | Allowance::BudgetSpent => Next::To(TicketState::NeedsHuman),
    }
}

/// The ticket lifecycle: where a ticket in `state` goes on `trigger`.
///
/// # Errors
///
/// [`InvalidTransition`] when the lifecycle has no such arrow, for instance anything but a
/// person's action on a ticket in `needs-human`.
pub fn next(state: TicketState, trigger: Trigger) -> Result<Next, InvalidTransition> {
    use TicketState as S;
    use Trigger as T;

    let next = match (state, trigger) {
        (_, T::MarkedReady) => Next::To(S::Ready),
        (_, T::Unlabelled | T::IssueClosed) => Next::Untracked,

        (S::Ready, T::SpecCheckStarted)
        | (
            S::WaitingUser,
            T::TrustedReply {
                to: Asker::SpecCheck,
            },
        ) => Next::To(S::SpecCheck),
        (S::SpecCheck, T::SpecQuestions) | (S::Running, T::AuthorQuestions) => {
            Next::To(S::WaitingUser)
        }
        (S::SpecCheck, T::SpecPassed { prerequisites_met }) => Next::To(if prerequisites_met {
            S::Queued
        } else {
            S::Blocked
        }),
        (S::WaitingUser, T::TrustedReply { to: Asker::Author }) | (S::Queued, T::SlotFree) => {
            Next::To(S::Running)
        }
        (S::Blocked, T::PrerequisitesMet) => Next::To(S::Queued),
        (S::SpecCheck | S::Blocked | S::Queued, T::DependencyUnsatisfiable)
        | (S::SpecCheck | S::Running, T::BudgetSpent)
        | (S::SpecCheck, T::SpecCheckFailed)
        | (S::Running, T::NothingToDo)
        | (S::Ci, T::CiTimedOut)
        | (S::Review, T::ReviewerNeedsHuman)
        | (S::Merging, T::SensitivePathTouched) => Next::To(S::NeedsHuman),

        (S::Running, T::AuthorDone) => Next::To(S::Publishing),
        (S::Running, T::AuthorFlaky)
        | (S::Publishing, T::PullRequestOpened)
        | (S::Merging, T::RebasedCleanly)
        | (S::Review | S::Merging, T::HeadNotReviewed) => Next::To(S::Ci),
        (S::Running, T::AuthorFailed { allowance })
        | (S::Publishing, T::RebaseConflict { allowance })
        | (S::Ci, T::CiRed { allowance })
        | (S::Merging, T::MergeConflict { allowance })
        | (
            S::Review,
            T::ChangesRequested {
                by: Requester::Reviewer,
                allowance,
            },
        )
        | (
            S::Ci | S::Review | S::Merging | S::AwaitingMerge,
            T::ChangesRequested {
                by: Requester::Person,
                allowance,
            },
        ) => back_to_author(allowance),

        (state, trigger) if trigger.stops_from_any_state() && state != S::NeedsHuman => {
            Next::To(S::NeedsHuman)
        }

        (S::Ci, T::CiGreen) => Next::To(S::Review),
        (S::Review, T::Approved { auto_merge }) => Next::To(if auto_merge {
            S::Merging
        } else {
            S::AwaitingMerge
        }),
        (S::Merging, T::MergeHeldBack) => Next::To(S::AwaitingMerge),

        (state, trigger) => return Err(InvalidTransition { state, trigger }),
    };
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Allowance::{AttemptsSpent, BudgetSpent, Left};
    use TicketState as S;
    use Trigger as T;

    const ALL_TRIGGERS: [Trigger; 39] = [
        T::MarkedReady,
        T::Unlabelled,
        T::IssueClosed,
        T::SpecCheckStarted,
        T::SpecQuestions,
        T::SpecPassed {
            prerequisites_met: true,
        },
        T::SpecPassed {
            prerequisites_met: false,
        },
        T::PrerequisitesMet,
        T::DependencyUnsatisfiable,
        T::SlotFree,
        T::TrustedReply {
            to: Asker::SpecCheck,
        },
        T::TrustedReply { to: Asker::Author },
        T::AuthorQuestions,
        T::AuthorDone,
        T::NothingToDo,
        T::AuthorFlaky,
        T::AuthorFailed { allowance: Left },
        T::BudgetSpent,
        T::SpecCheckFailed,
        T::PullRequestOpened,
        T::RebaseConflict { allowance: Left },
        T::CiGreen,
        T::CiRed { allowance: Left },
        T::CiTimedOut,
        T::ChangesRequested {
            by: Requester::Reviewer,
            allowance: Left,
        },
        T::ChangesRequested {
            by: Requester::Person,
            allowance: Left,
        },
        T::Approved { auto_merge: true },
        T::Approved { auto_merge: false },
        T::ReviewerNeedsHuman,
        T::RebasedCleanly,
        T::HeadNotReviewed,
        T::MergeConflict { allowance: Left },
        T::SensitivePathTouched,
        T::MergeHeldBack,
        T::ProfileLabelsConflict,
        T::UnknownProfile,
        T::ModelUnavailable,
        T::ModelUnpriced,
        T::IssueEdited,
    ];

    /// Every arrow of the state diagram in `docs/…/workflow/ticket-lifecycle.md`, with an
    /// allowance left.
    const ARROWS: [(TicketState, Trigger, TicketState); 38] = [
        (S::Ready, T::SpecCheckStarted, S::SpecCheck),
        (S::SpecCheck, T::SpecQuestions, S::WaitingUser),
        (
            S::SpecCheck,
            T::SpecPassed {
                prerequisites_met: false,
            },
            S::Blocked,
        ),
        (
            S::SpecCheck,
            T::SpecPassed {
                prerequisites_met: true,
            },
            S::Queued,
        ),
        (
            S::WaitingUser,
            T::TrustedReply {
                to: Asker::SpecCheck,
            },
            S::SpecCheck,
        ),
        (
            S::WaitingUser,
            T::TrustedReply { to: Asker::Author },
            S::Running,
        ),
        (S::Blocked, T::PrerequisitesMet, S::Queued),
        (S::SpecCheck, T::DependencyUnsatisfiable, S::NeedsHuman),
        (S::SpecCheck, T::BudgetSpent, S::NeedsHuman),
        (S::SpecCheck, T::SpecCheckFailed, S::NeedsHuman),
        (S::Blocked, T::DependencyUnsatisfiable, S::NeedsHuman),
        (S::Queued, T::DependencyUnsatisfiable, S::NeedsHuman),
        (S::Queued, T::SlotFree, S::Running),
        (S::Running, T::AuthorQuestions, S::WaitingUser),
        (S::Running, T::AuthorDone, S::Publishing),
        (S::Running, T::NothingToDo, S::NeedsHuman),
        (S::Running, T::BudgetSpent, S::NeedsHuman),
        (S::Running, T::AuthorFlaky, S::Ci),
        (S::Running, T::AuthorFailed { allowance: Left }, S::Running),
        (S::Publishing, T::PullRequestOpened, S::Ci),
        (
            S::Publishing,
            T::RebaseConflict { allowance: Left },
            S::Running,
        ),
        (S::Ci, T::CiGreen, S::Review),
        (S::Ci, T::CiRed { allowance: Left }, S::Running),
        (S::Ci, T::CiTimedOut, S::NeedsHuman),
        (
            S::Review,
            T::ChangesRequested {
                by: Requester::Reviewer,
                allowance: Left,
            },
            S::Running,
        ),
        (S::Review, T::Approved { auto_merge: true }, S::Merging),
        (
            S::Review,
            T::Approved { auto_merge: false },
            S::AwaitingMerge,
        ),
        (S::Review, T::ReviewerNeedsHuman, S::NeedsHuman),
        (S::Review, T::HeadNotReviewed, S::Ci),
        (S::Merging, T::RebasedCleanly, S::Ci),
        (S::Merging, T::HeadNotReviewed, S::Ci),
        (S::Merging, T::MergeConflict { allowance: Left }, S::Running),
        (S::Merging, T::SensitivePathTouched, S::NeedsHuman),
        (S::Merging, T::MergeHeldBack, S::AwaitingMerge),
        (
            S::Ci,
            T::ChangesRequested {
                by: Requester::Person,
                allowance: Left,
            },
            S::Running,
        ),
        (
            S::Review,
            T::ChangesRequested {
                by: Requester::Person,
                allowance: Left,
            },
            S::Running,
        ),
        (
            S::Merging,
            T::ChangesRequested {
                by: Requester::Person,
                allowance: Left,
            },
            S::Running,
        ),
        (
            S::AwaitingMerge,
            T::ChangesRequested {
                by: Requester::Person,
                allowance: Left,
            },
            S::Running,
        ),
    ];

    fn person_trigger(trigger: Trigger) -> bool {
        matches!(trigger, T::MarkedReady | T::Unlabelled | T::IssueClosed)
    }

    #[test]
    fn follows_every_arrow_of_the_diagram() {
        let arrows = ARROWS;

        for (from, trigger, to) in arrows {
            let next = next(from, trigger);

            assert_eq!(next, Ok(Next::To(to)), "{from} on {trigger:?}");
        }
    }

    #[test]
    fn marking_ready_restarts_a_ticket_from_any_state() {
        let states = TicketState::ALL;

        for state in states {
            let next = next(state, T::MarkedReady);

            assert_eq!(next, Ok(Next::To(S::Ready)), "from {state}");
        }
    }

    #[test]
    fn unlabelling_or_closing_untracks_a_ticket_from_any_state() {
        let states = TicketState::ALL;

        for state in states {
            for trigger in [T::Unlabelled, T::IssueClosed] {
                let next = next(state, trigger);

                assert_eq!(next, Ok(Next::Untracked), "{state} on {trigger:?}");
            }
        }
    }

    #[test]
    fn needs_human_is_left_only_by_a_person() {
        let state = S::NeedsHuman;

        for trigger in ALL_TRIGGERS.into_iter().filter(|t| !person_trigger(*t)) {
            let next = next(state, trigger);

            assert_eq!(next, Err(InvalidTransition { state, trigger }));
        }
    }

    #[test]
    fn a_loop_back_to_the_author_with_nothing_left_needs_a_human() {
        let loops: Vec<_> = ARROWS
            .into_iter()
            .filter(|(_, trigger, to)| *to == S::Running && has_allowance(*trigger))
            .collect();

        for spent in [AttemptsSpent, BudgetSpent] {
            for (from, trigger, _) in &loops {
                let next = next(*from, with_allowance(*trigger, spent));

                assert_eq!(next, Ok(Next::To(S::NeedsHuman)), "{from} on {trigger:?}");
            }
        }
        assert_eq!(loops.len(), 9);
    }

    #[test]
    fn refuses_a_trigger_off_the_diagram() {
        let off_diagram = [
            (S::Ready, T::SlotFree),
            (S::Queued, T::AuthorDone),
            (S::Review, T::CiGreen),
            (
                S::Publishing,
                T::ChangesRequested {
                    by: Requester::Person,
                    allowance: Left,
                },
            ),
            (
                S::Ci,
                T::ChangesRequested {
                    by: Requester::Reviewer,
                    allowance: Left,
                },
            ),
            (S::AwaitingMerge, T::RebasedCleanly),
        ];

        for (state, trigger) in off_diagram {
            let next = next(state, trigger);

            assert_eq!(next, Err(InvalidTransition { state, trigger }));
        }
    }

    #[test]
    fn accepts_nothing_but_the_diagram_and_a_persons_actions() {
        let pairs = TicketState::ALL.into_iter().flat_map(|state| {
            ALL_TRIGGERS
                .into_iter()
                .map(move |trigger| (state, trigger))
        });

        let accepted = pairs
            .filter(|(state, trigger)| next(*state, *trigger).is_ok())
            .filter(|(_, trigger)| !person_trigger(*trigger) && !trigger.stops_from_any_state())
            .count();

        assert_eq!(accepted, ARROWS.len());
    }

    #[test]
    fn a_ticket_that_cannot_run_or_was_edited_goes_to_a_person_from_any_working_state() {
        let working = TicketState::ALL.into_iter().filter(|s| *s != S::NeedsHuman);

        for state in working {
            for trigger in ALL_TRIGGERS
                .into_iter()
                .filter(|t| t.stops_from_any_state())
            {
                let next = next(state, trigger);

                assert_eq!(next, Ok(Next::To(S::NeedsHuman)), "{state} on {trigger:?}");
            }
        }
    }

    fn has_allowance(trigger: Trigger) -> bool {
        with_allowance(trigger, BudgetSpent) != trigger
    }

    fn with_allowance(trigger: Trigger, allowance: Allowance) -> Trigger {
        match trigger {
            T::AuthorFailed { .. } => T::AuthorFailed { allowance },
            T::RebaseConflict { .. } => T::RebaseConflict { allowance },
            T::CiRed { .. } => T::CiRed { allowance },
            T::MergeConflict { .. } => T::MergeConflict { allowance },
            T::ChangesRequested { by, .. } => T::ChangesRequested { by, allowance },
            other => other,
        }
    }
}
