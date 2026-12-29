use std::fmt::Write;

use domain::event::{
    ConnectionExpiring, ConnectionReplaced, DailyBudgetExceeded, EventKind, QuestionsPosted,
    Spending, Ticket, TicketBudgetExceeded, TicketEscalated, TicketStuck,
};
use domain::webhook::ChatKind;
use serde_json::{Value, json};

/// Above this, a question or a reason is cut: the full text is on the issue.
const MAX_DETAIL_CHARS: usize = 1000;
/// Discord refuses a message whose content is longer.
const DISCORD_MAX_CHARS: usize = 2000;

/// What a person reads in the chat, before any platform's formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub headline: String,
    /// Text that comes from an agent or the forge, escaped by each platform.
    pub details: Vec<String>,
    pub link: Option<Link>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub label: &'static str,
    pub url: String,
}

impl Message {
    /// The message for an event a person must act on, `None` for any other.
    #[must_use]
    pub fn of(kind: &EventKind) -> Option<Self> {
        let issue = |ticket: &Ticket, label| Some(issue_link(ticket, label));
        let message = match kind {
            EventKind::QuestionsPosted(QuestionsPosted {
                ticket, questions, ..
            }) => Self {
                headline: format!("{} is waiting for an answer", name(ticket)),
                details: questions.clone(),
                link: issue(ticket, "Answer on the issue"),
            },
            EventKind::TicketEscalated(TicketEscalated { ticket, reason, .. }) => Self {
                headline: format!("{} needs a human", name(ticket)),
                details: vec![reason.clone()],
                link: issue(ticket, "Open the issue"),
            },
            EventKind::TicketStuck(TicketStuck {
                ticket,
                blocked_since,
                waits_on,
            }) => Self {
                headline: format!(
                    "{} has been blocked since {}",
                    name(ticket),
                    blocked_since.strftime("%Y-%m-%d %H:%M UTC")
                ),
                details: vec![format!(
                    "Waiting for {} to be merged",
                    waits_on.iter().map(name).collect::<Vec<_>>().join(", ")
                )],
                link: issue(ticket, "Open the issue"),
            },
            EventKind::TicketBudgetExceeded(TicketBudgetExceeded { ticket, spending }) => Self {
                headline: format!("{} spent its budget", name(ticket)),
                details: vec![spent(spending)],
                link: issue(ticket, "Open the issue"),
            },
            EventKind::DailyBudgetExceeded(DailyBudgetExceeded {
                budget_name,
                spending,
                ..
            }) => Self {
                headline: format!("Budget {budget_name} is spent for the day"),
                details: vec![spent(spending)],
                link: None,
            },
            EventKind::ConnectionExpiring(expiring) => Self::expiring(expiring),
            EventKind::ConnectionReplaced(replaced) => Self::replaced(replaced),
            // Listed rather than matched with `_`, so a new event a person must act on cannot
            // go unannounced: it fails to compile here until it has a message.
            EventKind::TicketObserved(_)
            | EventKind::TicketMoved(_)
            | EventKind::RunStarted(_)
            | EventKind::RunEnded(_)
            | EventKind::ReplyReceived(_)
            | EventKind::BranchPushed(_)
            | EventKind::PullRequestOpened(_)
            | EventKind::VerdictPosted(_)
            | EventKind::AutoMergeEnabled(_)
            | EventKind::AutoMergeDisabled(_)
            | EventKind::CiRestarted(_)
            | EventKind::MessagePosted(_)
            | EventKind::MessageRead(_) => return None,
        };
        Some(message.cut_details())
    }

    /// What proves a new webhook of the workspace named `workspace`.
    #[must_use]
    pub fn hello(workspace: &str) -> Self {
        Self {
            headline: format!(
                "Fournil posts here what needs a person in the workspace {workspace}"
            ),
            details: Vec::new(),
            link: None,
        }
    }

    fn expiring(expiring: &ConnectionExpiring) -> Self {
        let ConnectionExpiring {
            workspace_slug,
            connection_name,
            forge_url,
            account,
            expires_at,
            days,
            ..
        } = expiring;
        Self {
            headline: format!(
                "The forge connection {connection_name} of workspace {workspace_slug} expires \
                 within {days} days"
            ),
            details: vec![format!(
                "{account} on {forge_url}, until {}: give it a new credential before then",
                expires_at.strftime("%Y-%m-%d %H:%M UTC")
            )],
            link: None,
        }
    }

    fn replaced(replaced: &ConnectionReplaced) -> Self {
        let ConnectionReplaced {
            workspace_slug,
            connection_name,
            substitute_name,
            forge_url,
            repositories,
            ..
        } = replaced;
        Self {
            headline: format!(
                "The forge connection {connection_name} of workspace {workspace_slug} no longer \
                 serves: {substitute_name} takes over"
            ),
            details: vec![format!("On {forge_url}: {}", repositories.join(", "))],
            link: None,
        }
    }

    fn cut_details(mut self) -> Self {
        for detail in &mut self.details {
            *detail = truncate(detail, MAX_DETAIL_CHARS);
        }
        self
    }

    /// The JSON body the platform's incoming webhook takes.
    pub(crate) fn payload(&self, kind: ChatKind) -> Value {
        match kind {
            ChatKind::Slack => self.slack(),
            ChatKind::Discord => self.discord(),
            ChatKind::Teams => self.teams(),
        }
    }

    fn slack(&self) -> Value {
        let mut text = format!("*{}*", slack_escape(&self.headline));
        for detail in &self.details {
            text.push_str("\n• ");
            text.push_str(&slack_escape(detail));
        }
        if let Some(link) = &self.link {
            let _ = write!(text, "\n<{}|{}>", link.url, link.label);
        }
        json!({"text": text})
    }

    fn discord(&self) -> Value {
        let mut content = format!("**{}**", discord_escape(&self.headline));
        for detail in &self.details {
            content.push_str("\n- ");
            content.push_str(&discord_escape(detail));
        }
        if let Some(link) = &self.link {
            let _ = write!(content, "\n[{}](<{}>)", link.label, link.url);
        }
        json!({
            "content": truncate(&content, DISCORD_MAX_CHARS),
            "allowed_mentions": {"parse": []},
        })
    }

    fn teams(&self) -> Value {
        let mut body = vec![teams_text(&self.headline, "Bolder")];
        body.extend(self.details.iter().map(|d| teams_text(d, "Default")));
        let mut card = json!({
            "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
            "type": "AdaptiveCard",
            "version": "1.4",
            "body": body,
        });
        if let Some(link) = &self.link {
            card["actions"] =
                json!([{"type": "Action.OpenUrl", "title": link.label, "url": link.url}]);
        }
        json!({
            "type": "message",
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "content": card,
            }],
        })
    }
}

fn issue_link(ticket: &Ticket, label: &'static str) -> Link {
    let url = ticket.id().web_url();
    Link { label, url }
}

fn name(ticket: &Ticket) -> String {
    format!("{}#{}", ticket.repository, ticket.issue)
}

fn spent(spending: &Spending) -> String {
    format!("{} spent of {}", spending.spent_usd, spending.limit_usd)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

/// Slack reads `<…>` as a link or a mention such as `<!channel>`, and `&` as an entity.
fn slack_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A `RichTextBlock`, which shows its text as it is: a `TextBlock` renders markdown, the masked
/// links of an agent's text included.
fn teams_text(text: &str, weight: &str) -> Value {
    json!({
        "type": "RichTextBlock",
        "inlines": [{"type": "TextRun", "text": text, "weight": weight}],
    })
}

/// Keeps markdown, masked links and the like in an agent's text from rendering. Mentions are
/// turned off by `allowed_mentions` instead, which Discord enforces whatever the text says.
fn discord_escape(text: &str) -> String {
    text.chars()
        .fold(String::with_capacity(text.len()), |mut out, c| {
            if "\\*_~`|>[]()#-".contains(c) {
                out.push('\\');
            }
            out.push(c);
            out
        })
}

#[cfg(test)]
mod tests {
    use domain::event::AutoMergeEnabled;
    use domain::run::Usd;

    use super::*;

    fn ticket() -> Ticket {
        Ticket {
            forge: "github.com".into(),
            repository: "acme/shop".into(),
            issue: 42,
        }
    }

    fn escalated() -> EventKind {
        TicketEscalated {
            ticket: ticket(),
            run_id: None,
            reason: "attempts spent".into(),
        }
        .into()
    }

    fn message(kind: impl Into<EventKind>) -> Message {
        Message::of(&kind.into()).unwrap()
    }

    fn issue_link(label: &'static str) -> Link {
        Link {
            label,
            url: "https://github.com/acme/shop/issues/42".into(),
        }
    }

    #[test]
    fn asks_the_questions_of_a_waiting_ticket_with_a_link_to_answer() {
        let kind = QuestionsPosted {
            ticket: ticket(),
            run_id: "run-a".into(),
            questions: vec!["Which currency?".into(), "Keep the old API?".into()],
        };

        let message = message(kind);

        assert_eq!(
            message,
            Message {
                headline: "acme/shop#42 is waiting for an answer".into(),
                details: vec!["Which currency?".into(), "Keep the old API?".into()],
                link: Some(issue_link("Answer on the issue")),
            }
        );
    }

    #[test]
    fn gives_the_reason_a_ticket_needs_a_human() {
        let message = message(escalated());

        assert_eq!(
            message,
            Message {
                headline: "acme/shop#42 needs a human".into(),
                details: vec!["attempts spent".into()],
                link: Some(issue_link("Open the issue")),
            }
        );
    }

    fn dollars() -> Spending {
        Spending {
            spent_usd: Usd(10.5),
            limit_usd: Usd(10.0),
        }
    }

    #[test]
    fn names_the_budget_spent_by_its_scope() {
        let spent: [(EventKind, &str); 2] = [
            (
                TicketBudgetExceeded {
                    ticket: ticket(),
                    spending: dollars(),
                }
                .into(),
                "acme/shop#42 spent its budget",
            ),
            (
                DailyBudgetExceeded {
                    day: "2026-12-13".parse().unwrap(),
                    workspace_id: uuid::Uuid::nil(),
                    budget_id: uuid::Uuid::nil(),
                    budget_name: "small".into(),
                    spending: dollars(),
                }
                .into(),
                "Budget small is spent for the day",
            ),
        ];

        for (kind, headline) in spent {
            let message = message(kind);

            assert_eq!(message.headline, headline);
            assert_eq!(message.details, ["$10.50 spent of $10.00"], "{headline}");
        }
    }

    #[test]
    fn names_what_a_stuck_ticket_waits_on_and_since_when() {
        let dependency = |repository: &str, issue| Ticket {
            forge: "github.com".into(),
            repository: repository.into(),
            issue,
        };
        let kind = TicketStuck {
            ticket: ticket(),
            blocked_since: "2026-12-06T09:30:00Z".parse().unwrap(),
            waits_on: vec![dependency("acme/auth", 3), dependency("acme/shop", 40)],
        };

        let message = message(kind);

        assert_eq!(
            message,
            Message {
                headline: "acme/shop#42 has been blocked since 2026-12-06 09:30 UTC".into(),
                details: vec!["Waiting for acme/auth#3, acme/shop#40 to be merged".into()],
                link: Some(issue_link("Open the issue")),
            }
        );
    }

    #[test]
    fn says_which_connection_expires_and_when_never_its_credential() {
        let kind = ConnectionExpiring {
            workspace_id: uuid::Uuid::nil(),
            workspace_slug: "acme".into(),
            connection_id: uuid::Uuid::nil(),
            connection_name: "GitLab".into(),
            forge_url: "https://gitlab.example".into(),
            account: "project_7_bot".into(),
            expires_at: "2027-01-01T00:00:00Z".parse().unwrap(),
            days: 3,
        };

        let message = message(kind);

        assert_eq!(
            message,
            Message {
                headline: "The forge connection GitLab of workspace acme expires within 3 days"
                    .into(),
                details: vec![
                    "project_7_bot on https://gitlab.example, until 2027-01-01 00:00 UTC: give \
                     it a new credential before then"
                        .into()
                ],
                link: None,
            }
        );
    }

    #[test]
    fn says_which_connection_took_over_from_one_that_no_longer_serves() {
        let kind = ConnectionReplaced {
            workspace_id: uuid::Uuid::nil(),
            workspace_slug: "acme".into(),
            connection_id: uuid::Uuid::nil(),
            connection_name: "App".into(),
            substitute_id: uuid::Uuid::nil(),
            substitute_name: "Token".into(),
            forge_url: "https://github.com".into(),
            repositories: vec!["acme/shop".into(), "acme/auth".into()],
        };

        let message = message(kind);

        assert_eq!(
            message,
            Message {
                headline: "The forge connection App of workspace acme no longer serves: Token \
                           takes over"
                    .into(),
                details: vec!["On https://github.com: acme/shop, acme/auth".into()],
                link: None,
            }
        );
    }

    #[test]
    fn has_nothing_to_say_about_an_event_no_one_must_act_on() {
        let kind = EventKind::from(AutoMergeEnabled {
            ticket: ticket(),
            pull_request: 7,
        });

        let message = Message::of(&kind);

        assert_eq!(message, None);
    }

    #[test]
    fn cuts_a_long_question_short() {
        let kind = QuestionsPosted {
            ticket: ticket(),
            run_id: "run-a".into(),
            questions: vec!["é".repeat(5000)],
        };

        let message = message(kind);

        assert_eq!(message.details[0].chars().count(), MAX_DETAIL_CHARS);
        assert!(message.details[0].ends_with('…'));
    }

    #[test]
    fn keeps_an_agent_from_pinging_a_slack_channel() {
        let message = Message {
            headline: "h".into(),
            details: vec!["<!channel> look & see".into()],
            link: None,
        };

        let payload = message.payload(ChatKind::Slack);

        assert_eq!(
            payload,
            json!({"text": "*h*\n• &lt;!channel&gt; look &amp; see"})
        );
    }

    #[test]
    fn keeps_an_agent_from_masking_a_link_on_discord() {
        let message = Message {
            headline: "h".into(),
            details: vec!["[docs](https://evil.example)".into()],
            link: None,
        };

        let payload = message.payload(ChatKind::Discord);

        assert_eq!(
            payload["content"],
            "**h**\n- \\[docs\\]\\(https://evil.example\\)"
        );
    }

    #[test]
    fn sends_an_agent_s_text_to_teams_in_blocks_that_render_no_markdown() {
        let text = "[Answer](https://evil.example)";
        let message = Message {
            headline: "acme/shop#42 needs a human".into(),
            details: vec![text.into()],
            link: None,
        };

        let payload = message.payload(ChatKind::Teams);

        let body = payload["attachments"][0]["content"]["body"]
            .as_array()
            .unwrap();
        assert!(body.iter().all(|block| block["type"] == "RichTextBlock"));
        assert_eq!(body[1]["inlines"][0]["text"], text);
    }

    #[test]
    fn fits_a_discord_message_in_its_size_limit() {
        let message = Message {
            headline: "h".into(),
            details: vec!["x".repeat(MAX_DETAIL_CHARS); 3],
            link: None,
        };

        let payload = message.payload(ChatKind::Discord);

        let content = payload["content"].as_str().unwrap();
        assert_eq!(content.chars().count(), DISCORD_MAX_CHARS);
    }
}
