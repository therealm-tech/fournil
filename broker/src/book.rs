use std::collections::{HashMap, HashSet};

use domain::event::{Event, EventId, EventKind, Payload, TicketMoved};
use domain::ports::broker::BrokerMessage;
use domain::ports::event_log::Position;
use domain::ticket::TicketId;
use uuid::Uuid;

/// How many of the latest messages of each of its projects a ticket can still receive.
pub const WINDOW: usize = 20;

#[derive(Debug, Clone)]
struct Posted {
    id: EventId,
    time: jiff::Timestamp,
    workspace: Option<Uuid>,
    projects: Vec<String>,
    from: TicketId,
    run: String,
    text: String,
}

/// What the broker knows, all of it read from the event log: the messages posted, which
/// ticket read which, and when each ticket was let go.
#[derive(Debug, Default)]
pub struct Book {
    messages: Vec<Posted>,
    read: HashMap<TicketId, HashSet<EventId>>,
    let_go: HashMap<TicketId, jiff::Timestamp>,
    /// How far in the log it read.
    pub position: Position,
}

impl Book {
    /// The types of the events it learns from.
    pub const TYPES: &[&str] = &[
        "tech.therealm.fournil.message.posted",
        "tech.therealm.fournil.message.read",
        "tech.therealm.fournil.ticket.moved",
    ];

    pub fn apply(&mut self, event: &Event) {
        let Payload::Known(kind) = &event.payload else {
            return;
        };
        match kind {
            EventKind::MessagePosted(posted) => self.messages.push(Posted {
                id: event.id,
                time: event.time,
                workspace: posted.workspace_id,
                projects: posted.projects.clone(),
                from: posted.ticket.id(),
                run: posted.run_id.clone(),
                text: posted.text.clone(),
            }),
            EventKind::MessageRead(read) => self
                .read
                .entry(read.ticket.id())
                .or_default()
                .extend(read.message_ids.iter().copied()),
            EventKind::TicketMoved(TicketMoved {
                ticket, to: None, ..
            }) => {
                self.let_go.insert(ticket.id(), event.time);
            }
            _ => {}
        }
    }

    /// The messages `reader` has not read among the [`WINDOW`] latest that the other tickets
    /// of each of `projects` posted while they were open, from runs of `workspace`, oldest first,
    /// each once. A ticket let go takes its messages with it: once merged, what they said is on
    /// the default branch.
    pub fn unread(
        &self,
        workspace: Uuid,
        projects: &[String],
        reader: &TicketId,
    ) -> Vec<BrokerMessage> {
        let read = self.read.get(reader);
        let live: Vec<&Posted> = self
            .messages
            .iter()
            .filter(|m| m.workspace == Some(workspace) && m.from != *reader && self.is_live(m))
            .collect();
        let reachable: HashSet<EventId> = projects
            .iter()
            .flat_map(|project| {
                let posted = live.iter().rev().filter(|m| m.projects.contains(project));
                posted.take(WINDOW).map(|m| m.id)
            })
            .collect();
        live.iter()
            .filter(|m| reachable.contains(&m.id))
            .filter(|m| read.is_none_or(|read| !read.contains(&m.id)))
            .map(|m| BrokerMessage {
                id: m.id,
                time: m.time,
                from: m.from.clone(),
                text: m.text.clone(),
            })
            .collect()
    }

    fn is_live(&self, message: &Posted) -> bool {
        self.let_go
            .get(&message.from)
            .is_none_or(|let_go| *let_go < message.time)
    }

    /// How many messages the run posted.
    pub fn posted_by(&self, run: &str) -> usize {
        self.messages.iter().filter(|m| m.run == run).count()
    }
}

#[cfg(test)]
mod tests {
    use domain::event::{Cause, MessagePosted, MessageRead, NewEvent, Source, Ticket};
    use domain::lifecycle::{Next, Trigger};
    use domain::repo::RepoRef;
    use domain::ticket::{IssueNumber, TicketState};

    use super::*;

    fn shop() -> Vec<String> {
        vec!["shop".into()]
    }

    fn acme() -> Uuid {
        Uuid::from_u128(0xac)
    }

    fn ticket(issue: u64) -> TicketId {
        TicketId {
            repo: RepoRef::new("github.com", "acme/shop"),
            issue: IssueNumber(issue),
        }
    }

    fn at(second: u32) -> jiff::Timestamp {
        format!("2026-12-13T10:00:{second:02}Z").parse().unwrap()
    }

    fn event(second: u32, kind: impl Into<EventKind>) -> Event {
        NewEvent::new(Source::Broker, at(second), &Cause::start(), kind).stored(EventId::generate())
    }

    fn posted_in(projects: &[&str], second: u32, from: u64, text: &str) -> Event {
        event(
            second,
            MessagePosted {
                ticket: (&ticket(from)).into(),
                workspace_id: Some(acme()),
                projects: projects.iter().map(|p| (*p).to_owned()).collect(),
                run_id: format!("run-of-{from}"),
                role: "author".into(),
                text: text.into(),
            },
        )
    }

    fn posted(second: u32, from: u64, text: &str) -> Event {
        posted_in(&["shop"], second, from, text)
    }

    fn read(by: u64, messages: &[&Event]) -> Event {
        event(
            59,
            MessageRead {
                ticket: Ticket::from(&ticket(by)),
                projects: shop(),
                run_id: format!("run-of-{by}"),
                role: "author".into(),
                message_ids: messages.iter().map(|m| m.id).collect(),
            },
        )
    }

    fn let_go(second: u32, issue: u64) -> Event {
        event(
            second,
            TicketMoved::new(
                &ticket(issue),
                None,
                0,
                TicketState::Merging,
                Trigger::IssueClosed,
                Next::Untracked,
            ),
        )
    }

    fn book(events: &[&Event]) -> Book {
        let mut book = Book::default();
        for e in events {
            book.apply(e);
        }
        book
    }

    fn texts(messages: &[BrokerMessage]) -> Vec<&str> {
        messages.iter().map(|m| m.text.as_str()).collect()
    }

    #[test]
    fn asks_the_log_for_every_type_it_learns_from() {
        let first = posted(1, 2, "first");

        let types = [
            first.type_name().to_owned(),
            read(1, &[&first]).type_name().to_owned(),
            let_go(2, 2).type_name().to_owned(),
        ];

        assert_eq!(Book::TYPES, types);
    }

    #[test]
    fn hands_a_ticket_what_the_other_tickets_of_its_project_posted_oldest_first() {
        let book = book(&[
            &posted(1, 2, "first"),
            &posted(2, 3, "second"),
            &posted(3, 1, "mine"),
        ]);

        let unread = book.unread(acme(), &shop(), &ticket(1));

        assert_eq!(texts(&unread), ["first", "second"]);
    }

    #[test]
    fn never_lets_a_message_cross_into_another_project() {
        let book = book(&[&posted_in(&["blog"], 1, 2, "elsewhere")]);

        let unread = book.unread(acme(), &shop(), &ticket(1));

        assert!(unread.is_empty(), "{unread:?}");
    }

    #[test]
    fn leaves_out_what_the_ticket_already_read() {
        let first = posted(1, 2, "first");
        let book = book(&[&first, &posted(2, 2, "second"), &read(1, &[&first])]);

        let unread = book.unread(acme(), &shop(), &ticket(1));

        assert_eq!(texts(&unread), ["second"]);
    }

    #[test]
    fn drops_the_messages_of_a_ticket_let_go_but_not_those_it_posts_after() {
        let book = book(&[
            &posted(1, 2, "before"),
            &let_go(2, 2),
            &posted(3, 2, "after"),
        ]);

        let unread = book.unread(acme(), &shop(), &ticket(1));

        assert_eq!(texts(&unread), ["after"]);
    }

    #[test]
    fn keeps_only_the_latest_messages_of_the_window() {
        let events: Vec<Event> = (0..25)
            .map(|second| posted(second, 2, &second.to_string()))
            .collect();
        let book = book(&events.iter().collect::<Vec<_>>());

        let unread = book.unread(acme(), &shop(), &ticket(1));

        assert_eq!(unread.len(), WINDOW);
        assert_eq!(unread[0].text, "5");
    }

    #[test]
    fn counts_the_messages_a_run_posted() {
        let book = book(&[&posted(1, 2, "a"), &posted(2, 2, "b"), &posted(3, 3, "c")]);

        let count = book.posted_by("run-of-2");

        assert_eq!(count, 2);
    }

    #[test]
    fn delivers_a_message_shared_by_two_projects_once() {
        let message = posted_in(&["shop", "payments"], 1, 2, "currency is required");
        let book = book(&[&message]);
        let projects = ["shop".to_owned(), "payments".to_owned()];

        let unread = book.unread(acme(), &projects, &ticket(1));

        assert_eq!(texts(&unread), ["currency is required"]);
    }

    #[test]
    fn delivers_nothing_of_a_project_the_reader_is_not_in() {
        let message = posted_in(&["payments"], 1, 2, "currency is required");
        let book = book(&[&message]);

        let unread = book.unread(acme(), &shop(), &ticket(1));

        assert_eq!(texts(&unread), [""; 0]);
    }

    #[test]
    fn lets_no_project_crowd_out_the_messages_of_another() {
        let mut messages = vec![posted_in(&["payments"], 0, 2, "currency is required")];
        messages.extend((1..=20).map(|n| posted_in(&["shop"], n, 3, "noise")));
        let book = book(&messages.iter().collect::<Vec<_>>());
        let projects = ["shop".to_owned(), "payments".to_owned()];

        let unread = book.unread(acme(), &projects, &ticket(1));

        assert_eq!(unread.len(), WINDOW + 1);
        assert_eq!(texts(&unread)[0], "currency is required");
    }
}
