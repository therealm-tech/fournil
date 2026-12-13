use std::collections::HashSet;

use domain::ports::forge::CiStatus;
use jiff::Timestamp;

use crate::model::{CheckRun, CommitStatus};

/// One check run or commit status, reduced to what the fold needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signal {
    pub(crate) name: String,
    pub(crate) state: SignalState,
    pub(crate) since: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignalState {
    Pending,
    Passed,
    Failed,
}

impl From<&CheckRun> for Signal {
    fn from(run: &CheckRun) -> Self {
        let state = if run.status == "completed" {
            match run.conclusion.as_deref() {
                Some("success" | "neutral" | "skipped") => SignalState::Passed,
                _ => SignalState::Failed,
            }
        } else {
            SignalState::Pending
        };
        Self {
            name: run.name.clone(),
            state,
            since: run.started_at,
        }
    }
}

impl From<&CommitStatus> for Signal {
    fn from(status: &CommitStatus) -> Self {
        let state = match status.state.as_str() {
            "success" => SignalState::Passed,
            "pending" => SignalState::Pending,
            _ => SignalState::Failed,
        };
        Self {
            name: status.context.clone(),
            state,
            since: Some(status.created_at),
        }
    }
}

/// Folds every check of a commit into one status. A check the branch requires that has not
/// reported yet is pending since `first_seen`: right after a push, GitHub may not have
/// registered the workflows yet, and reading that as "no CI" would skip the gate.
pub(crate) fn fold(signals: &[Signal], required: &[String], first_seen: Timestamp) -> CiStatus {
    if signals.iter().any(|s| s.state == SignalState::Failed) {
        return CiStatus::Red;
    }
    let reported: HashSet<&str> = signals.iter().map(|s| s.name.as_str()).collect();
    let missing = required.iter().any(|r| !reported.contains(r.as_str()));
    let pending_since = signals
        .iter()
        .filter(|s| s.state == SignalState::Pending)
        .map(|s| s.since.unwrap_or(first_seen))
        .chain(missing.then_some(first_seen))
        .min();
    match pending_since {
        Some(since) => CiStatus::Pending { since },
        None if signals.is_empty() => CiStatus::None,
        None => CiStatus::Green,
    }
}

/// The last lines of a job log, as much as an agent needs to see why it failed.
pub(crate) fn log_tail(log: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = log.lines().collect();
    lines[lines.len().saturating_sub(max_lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use SignalState::{Failed, Passed, Pending};

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn signal(name: &str, state: SignalState, since: i64) -> Signal {
        Signal {
            name: name.into(),
            state,
            since: Some(at(since)),
        }
    }

    #[test]
    fn a_commit_without_checks_has_no_ci() {
        let signals = [];

        let status = fold(&signals, &[], at(0));

        assert_eq!(status, CiStatus::None);
    }

    #[test]
    fn one_failure_makes_the_commit_red_even_with_checks_pending() {
        let signals = [
            signal("test", SignalState::Pending, 1),
            signal("lint", SignalState::Failed, 2),
        ];

        let status = fold(&signals, &[], at(0));

        assert_eq!(status, CiStatus::Red);
    }

    #[test]
    fn pending_checks_are_pending_since_the_earliest_start() {
        let signals = [
            signal("test", SignalState::Pending, 30),
            signal("lint", SignalState::Pending, 10),
            signal("fmt", SignalState::Passed, 5),
        ];

        let status = fold(&signals, &[], at(0));

        assert_eq!(status, CiStatus::Pending { since: at(10) });
    }

    #[test]
    fn a_required_check_not_reported_yet_is_pending_since_first_seen() {
        let required = ["test".to_owned()];

        let status = fold(&[], &required, at(7));

        assert_eq!(status, CiStatus::Pending { since: at(7) });
    }

    #[test]
    fn every_check_passed_and_reported_is_green() {
        let signals = [
            signal("test", SignalState::Passed, 1),
            signal("lint", SignalState::Passed, 2),
        ];
        let required = ["test".to_owned()];

        let status = fold(&signals, &required, at(0));

        assert_eq!(status, CiStatus::Green);
    }

    #[test]
    fn reads_check_run_conclusions() {
        let run = |status: &str, conclusion: Option<&str>| CheckRun {
            id: 1,
            name: "test".into(),
            status: status.into(),
            conclusion: conclusion.map(str::to_owned),
            started_at: None,
            app: None,
            output: crate::model::CheckOutput::default(),
        };
        let runs = [
            run("queued", None),
            run("in_progress", None),
            run("completed", Some("success")),
            run("completed", Some("skipped")),
            run("completed", Some("neutral")),
            run("completed", Some("failure")),
            run("completed", Some("cancelled")),
            run("completed", Some("timed_out")),
            run("completed", Some("action_required")),
        ];

        let states: Vec<_> = runs.iter().map(|r| Signal::from(r).state).collect();

        assert_eq!(
            states,
            [
                Pending, Pending, Passed, Passed, Passed, Failed, Failed, Failed, Failed
            ]
        );
    }

    #[test]
    fn reads_commit_status_states() {
        let status = |state: &str| CommitStatus {
            context: "ci/legacy".into(),
            state: state.into(),
            description: None,
            target_url: None,
            created_at: at(0),
        };
        let statuses = ["pending", "success", "failure", "error"].map(status);

        let read: Vec<_> = statuses.iter().map(|s| Signal::from(s).state).collect();

        assert_eq!(read, [Pending, Passed, Failed, Failed]);
    }

    #[test]
    fn keeps_the_last_lines_of_a_log() {
        let log = "one\ntwo\nthree\nfour";

        let tail = log_tail(log, 2);

        assert_eq!(tail, "three\nfour");
    }
}
