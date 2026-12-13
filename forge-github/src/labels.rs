use domain::ticket::TicketState;
use jiff::Timestamp;

use crate::model::{Label, TimelineEvent, User};

/// The state an issue's `fournil::*` labels stand for. GitHub has no scoped labels, so an
/// issue can carry several: the one applied last wins, as a person adding `fournil::ready`
/// to a ticket without removing its previous state means `ready`.
pub(crate) fn resolve_state(labels: &[Label], timeline: &[TimelineEvent]) -> Option<TicketState> {
    let present: Vec<TicketState> = labels
        .iter()
        .filter_map(|l| TicketState::from_label(&l.name))
        .collect();
    if present.len() <= 1 {
        return present.first().copied();
    }
    timeline
        .iter()
        .rev()
        .filter(|e| e.event == "labeled")
        .filter_map(|e| TicketState::from_label(&e.label.as_ref()?.name))
        .find(|state| present.contains(state))
        .or_else(|| present.first().copied())
}

/// Who applied `fournil::ready` last, and when.
pub(crate) fn last_ready(timeline: &[TimelineEvent]) -> Option<(User, Timestamp)> {
    let ready = TicketState::Ready.label();
    timeline.iter().rev().find_map(|e| {
        let applied = e.event == "labeled" && e.label.as_ref()?.name == ready;
        applied.then(|| Some((e.actor.clone()?, e.created_at?)))?
    })
}

pub(crate) fn color(state: TicketState) -> &'static str {
    match state {
        TicketState::Ready => "0e8a16",
        TicketState::WaitingUser | TicketState::Blocked => "fbca04",
        TicketState::NeedsHuman => "d93f0b",
        _ => "1d76db",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(name: &str) -> Label {
        Label { name: name.into() }
    }

    fn labeled(name: &str, by: &str, second: i64) -> TimelineEvent {
        TimelineEvent {
            event: "labeled".into(),
            actor: Some(User {
                login: by.into(),
                kind: "User".into(),
            }),
            created_at: Some(Timestamp::from_second(1_800_000_000 + second).unwrap()),
            label: Some(label(name)),
        }
    }

    #[test]
    fn a_single_fournil_label_is_the_state() {
        let labels = [label("bug"), label("fournil::queued")];

        let state = resolve_state(&labels, &[]);

        assert_eq!(state, Some(TicketState::Queued));
    }

    #[test]
    fn an_issue_without_a_known_fournil_label_has_no_state() {
        let labels = [label("bug"), label("fournil::unknown")];

        let state = resolve_state(&labels, &[]);

        assert_eq!(state, None);
    }

    #[test]
    fn the_label_applied_last_wins_among_several() {
        let labels = [label("fournil::needs-human"), label("fournil::ready")];
        let timeline = [
            labeled("fournil::ready", "alice", 1),
            labeled("fournil::needs-human", "fournil[bot]", 2),
            labeled("fournil::ready", "alice", 3),
            labeled("bug", "bob", 4),
        ];

        let state = resolve_state(&labels, &timeline);

        assert_eq!(state, Some(TicketState::Ready));
    }

    #[test]
    fn finds_who_applied_ready_last() {
        let timeline = [
            labeled("fournil::ready", "mallory", 1),
            labeled("fournil::ready", "alice", 2),
            labeled("fournil::running", "fournil[bot]", 3),
        ];

        let ready = last_ready(&timeline);

        let (user, at) = ready.unwrap();
        assert_eq!(user.login, "alice");
        assert_eq!(at, Timestamp::from_second(1_800_000_002).unwrap());
    }

    #[test]
    fn an_issue_never_labelled_ready_has_no_ready_author() {
        let timeline = [labeled("fournil::queued", "fournil[bot]", 1)];

        let ready = last_ready(&timeline);

        assert!(ready.is_none());
    }
}
