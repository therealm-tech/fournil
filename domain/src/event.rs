use serde::{Deserialize, Serialize};

use crate::lifecycle::{Next, Trigger};
use crate::outcome::{Role, Verdict};
use crate::ports::engine::EngineEvent;
use crate::repo::RepoRef;
use crate::run::{CommitId, Model, RunEnd, RunId, SessionId, Usd};
use crate::ticket::{TicketId, TicketState};

/// One line of the event log. The ticket and the run it belongs to make the story of either a
/// filter on the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub at: jiff::Timestamp,
    /// `None` for an event about a milestone.
    pub ticket: Option<TicketId>,
    pub run: Option<RunId>,
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetScope {
    Ticket,
    Daily,
    Milestone,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EventKind {
    TicketObserved {
        state: TicketState,
    },
    StateChanged {
        from: TicketState,
        trigger: Trigger,
        to: Next,
    },
    RunStarted {
        role: Role,
        model: Model,
        /// The commit the run started from, which holds the skills it loads.
        base: CommitId,
        resume: Option<SessionId>,
    },
    Engine {
        report: EngineEvent,
    },
    RunEnded {
        end: RunEnd,
        cost: Usd,
    },
    WaitingForUser {
        questions: Vec<String>,
    },
    ReplyReceived {
        from: String,
    },
    BranchPushed {
        branch: String,
        tip: CommitId,
    },
    PullRequestOpened {
        url: String,
    },
    CiRerun,
    VerdictPosted {
        verdict: Verdict,
    },
    AutoMergeEnabled,
    NeedsHuman {
        reason: String,
    },
    BudgetExceeded {
        scope: BudgetScope,
        spent: Usd,
        limit: Usd,
    },
    MilestoneClosed {
        repo: RepoRef,
        milestone: String,
    },
    /// A milestone closed with open issues, which is not released, or a milestone that
    /// another repository's tickets have waited on too long.
    MilestoneStuck {
        repo: RepoRef,
        milestone: String,
        reason: String,
    },
    /// The release pull request is open, for a person to merge.
    ReleasePullRequestOpened {
        repo: RepoRef,
        version: String,
        url: String,
    },
    ReleasePublished {
        repo: RepoRef,
        version: String,
        url: String,
    },
}

impl Event {
    /// Whether a person must act on it: what the notifier sends.
    #[must_use]
    pub fn needs_attention(&self) -> bool {
        matches!(
            self.kind,
            EventKind::WaitingForUser { .. }
                | EventKind::NeedsHuman { .. }
                | EventKind::BudgetExceeded { .. }
                | EventKind::MilestoneStuck { .. }
                | EventKind::ReleasePullRequestOpened { .. }
                | EventKind::ReleasePublished { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::IssueNumber;

    fn event(kind: EventKind) -> Event {
        Event {
            at: "2026-12-13T10:00:00Z".parse().unwrap(),
            ticket: Some(TicketId {
                repo: RepoRef::new("github", "acme/shop"),
                issue: IssueNumber(42),
            }),
            run: Some(RunId("0193c1f0-0000-7000-8000-000000000000".into())),
            kind,
        }
    }

    #[test]
    fn serializes_as_one_flat_json_object_naming_its_ticket_and_run() {
        let event = event(EventKind::NeedsHuman {
            reason: "attempts spent".into(),
        });

        let json = serde_json::to_value(&event).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "at": "2026-12-13T10:00:00Z",
                "ticket": {"repo": {"forge": "github", "path": "acme/shop"}, "issue": 42},
                "run": "0193c1f0-0000-7000-8000-000000000000",
                "event": "needs_human",
                "reason": "attempts spent",
            })
        );
    }

    #[test]
    fn reads_back_what_it_wrote() {
        let line = serde_json::to_string(&event(EventKind::StateChanged {
            from: TicketState::Review,
            trigger: Trigger::Approved { auto_merge: true },
            to: Next::To(TicketState::Merging),
        }))
        .unwrap();

        let back: Event = serde_json::from_str(&line).unwrap();

        assert_eq!(
            back,
            event(EventKind::StateChanged {
                from: TicketState::Review,
                trigger: Trigger::Approved { auto_merge: true },
                to: Next::To(TicketState::Merging),
            })
        );
    }

    #[test]
    fn only_what_a_person_must_act_on_needs_attention() {
        let events = [
            event(EventKind::WaitingForUser { questions: vec![] }),
            event(EventKind::NeedsHuman { reason: "x".into() }),
            event(EventKind::BudgetExceeded {
                scope: BudgetScope::Daily,
                spent: Usd(10.0),
                limit: Usd(10.0),
            }),
            event(EventKind::MilestoneStuck {
                repo: RepoRef::new("github", "acme/shop"),
                milestone: "1.2.0".into(),
                reason: "open issues".into(),
            }),
            event(EventKind::ReleasePublished {
                repo: RepoRef::new("github", "acme/shop"),
                version: "1.2.0".into(),
                url: "https://example.com".into(),
            }),
            event(EventKind::ReleasePullRequestOpened {
                repo: RepoRef::new("github", "acme/shop"),
                version: "1.2.0".into(),
                url: "https://example.com".into(),
            }),
            event(EventKind::AutoMergeEnabled),
            event(EventKind::CiRerun),
        ];

        let attention = events.map(|e| e.needs_attention());

        assert_eq!(
            attention,
            [true, true, true, true, true, true, false, false]
        );
    }
}
