use domain::event::EventKind;
use domain::repo::RepoRef;
use domain::ticket::{IssueNumber, TicketId, TicketState};
use serde::Deserialize;
use serde_json::Value;

/// One event of the log as the UI keeps it: the CloudEvents attributes, the data as written,
/// and the ids the API filters on, read once.
#[derive(Debug, Clone, PartialEq)]
pub struct LoggedEvent {
    pub id: String,
    pub kind: String,
    pub source: String,
    pub subject: String,
    pub time: jiff::Timestamp,
    pub correlation_id: Option<String>,
    pub data: Value,
    pub repository: Option<RepoRef>,
    pub issue: Option<u64>,
    pub run_id: Option<String>,
    /// The workspace a run or a broker message was charged to, when the event names one.
    pub workspace: Option<uuid::Uuid>,
    /// Whether a person must act on it: what the notifier sends, and a pull request left for a
    /// person to merge.
    pub needs_attention: bool,
}

/// The attributes the UI reads; any other is ignored, as a newer fournil may add some.
#[derive(Deserialize)]
struct Envelope {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    source: String,
    subject: String,
    time: jiff::Timestamp,
    correlationid: Option<String>,
    #[serde(default)]
    data: Value,
}

impl LoggedEvent {
    /// Reads one document of the log. A type this version of fournil does not know reads like any
    /// other, its data kept as it is.
    ///
    /// # Errors
    ///
    /// A document without the attributes every event carries.
    pub fn parse(document: Value) -> serde_json::Result<Self> {
        let needs_attention = match domain::event::Event::deserialize(&document) {
            Ok(event) => match event.payload {
                domain::event::Payload::Known(EventKind::TicketMoved(moved)) => {
                    moved.to.as_deref() == Some(TicketState::AwaitingMerge.as_str())
                }
                domain::event::Payload::Known(kind) => kind.needs_attention(),
                domain::event::Payload::Unknown { .. } => false,
            },
            Err(_) => false,
        };
        let envelope = Envelope::deserialize(document)?;
        let text = |field: &str| envelope.data.get(field).and_then(Value::as_str);
        let repository = text("forge")
            .zip(text("repository"))
            .map(|(forge, path)| RepoRef::new(forge, path));
        let issue = envelope.data.get("issue").and_then(Value::as_u64);
        let run_id = text("runId").map(str::to_owned);
        let workspace = text("workspaceId").and_then(|id| id.parse().ok());
        Ok(Self {
            id: envelope.id,
            kind: envelope.kind,
            source: envelope.source,
            subject: envelope.subject,
            time: envelope.time,
            correlation_id: envelope.correlationid,
            repository,
            issue,
            run_id,
            workspace,
            needs_attention,
            data: envelope.data,
        })
    }

    #[must_use]
    pub fn ticket(&self) -> Option<TicketId> {
        Some(TicketId {
            repo: self.repository.clone()?,
            issue: IssueNumber(self.issue?),
        })
    }

    #[must_use]
    pub fn text(&self, field: &str) -> Option<&str> {
        self.data.get(field).and_then(Value::as_str)
    }

    /// The projects a broker message was shared in. One posted while a ticket had one project
    /// names it alone, under `project`.
    pub fn projects(&self) -> impl Iterator<Item = &str> {
        let many = self.data.get("projects").and_then(Value::as_array);
        many.into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(self.text("project"))
    }

    pub fn timestamp(&self, field: &str) -> Option<jiff::Timestamp> {
        self.text(field)?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN_ENDED: &str = r#"{"specversion":"1.0","id":"0193c1f8-2e40-7c3a-a1b5-6d2f9e8c4a71","source":"/fournil/scheduler","type":"tech.therealm.fournil.run.ended","subject":"ticket/github.com:acme/shop#42","time":"2026-12-13T10:30:00Z","correlationid":"c1","causationid":"c1","datacontenttype":"application/json","data":{"forge":"github.com","repository":"acme/shop","issue":42,"runId":"r1","role":"author","end":"finished","costUsd":1.375,"costComplete":true,"startedAt":"2026-12-13T10:00:00Z"}}"#;

    fn document(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn keeps_a_type_it_does_not_know_with_its_data() {
        let document = document(&RUN_ENDED.replace("run.ended", "run.paused"));

        let event = LoggedEvent::parse(document).unwrap();

        assert_eq!(event.kind, "tech.therealm.fournil.run.paused");
        assert_eq!(event.data["costUsd"], 1.375);
    }

    #[test]
    fn reads_the_ticket_and_run_the_data_names() {
        let document = document(RUN_ENDED);

        let event = LoggedEvent::parse(document).unwrap();

        assert_eq!(
            event.ticket().map(|t| t.to_string()),
            Some("github.com:acme/shop#42".to_owned())
        );
        assert_eq!(event.run_id.as_deref(), Some("r1"));
    }

    #[test]
    fn says_a_known_type_needs_a_person_as_the_catalogue_does() {
        let document = document(
            r#"{"specversion":"1.0","id":"0193c1f8-2e40-7c3a-a1b5-6d2f9e8c4a72","source":"/fournil/scheduler","type":"tech.therealm.fournil.ticket.escalated","subject":"ticket/github.com:acme/shop#1","time":"2026-12-13T10:00:00Z","correlationid":"c","causationid":"c","data":{"forge":"github.com","repository":"acme/shop","issue":1,"runId":null,"reason":"attempts spent"}}"#,
        );

        let event = LoggedEvent::parse(document).unwrap();

        assert!(event.needs_attention);
    }

    #[test]
    fn says_a_pull_request_left_for_a_person_to_merge_needs_one() {
        let document = serde_json::json!({"specversion": "1.0", "id": "0193c1f8-2e40-7c3a-a1b5-6d2f9e8c4a73", "source": "/fournil/scheduler", "type": "tech.therealm.fournil.ticket.moved", "subject": "ticket/github.com:acme/shop#1", "time": "2026-12-13T10:00:00Z", "correlationid": "c", "causationid": "c", "data": {"forge": "github.com", "repository": "acme/shop", "issue": 1, "runId": null, "version": 1, "from": "review", "trigger": "approved", "to": "awaiting-merge"}});

        let event = LoggedEvent::parse(document).unwrap();

        assert!(event.needs_attention);
    }

    #[test]
    fn refuses_a_document_without_the_attributes_of_an_event() {
        let document = serde_json::json!({"specversion": "1.0", "id": "e1"});

        let event = LoggedEvent::parse(document);

        assert!(event.is_err());
    }
}
