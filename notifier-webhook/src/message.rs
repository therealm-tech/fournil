use std::fmt::Write;

use domain::config::ChatKind;
use domain::event::{BudgetScope, Event, EventKind};
use domain::repo::ForgeDirectory;
use domain::run::Usd;
use domain::ticket::TicketId;
use serde_json::{Value, json};

/// Above this, a question or a reason is cut: the full text is on the issue.
const MAX_DETAIL_CHARS: usize = 1000;
/// Discord refuses a message whose content is longer.
const DISCORD_MAX_CHARS: usize = 2000;

/// What a person reads in the chat, before any platform's formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    pub headline: String,
    /// Text that comes from an agent or the forge, escaped by each platform.
    pub details: Vec<String>,
    pub link: Option<Link>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub label: &'static str,
    pub url: String,
}

impl Message {
    /// The message for an event a person must act on, `None` for any other.
    pub(crate) fn of(event: &Event, forges: &ForgeDirectory) -> Option<Self> {
        let ticket = event.ticket.as_ref();
        let issue = |label| {
            ticket
                .and_then(|t| forges.issue_url(t))
                .map(|url| Link { label, url })
        };
        let message = match &event.kind {
            EventKind::WaitingForUser { questions } => Self {
                headline: format!("{} is waiting for an answer", name(ticket)),
                details: questions.clone(),
                link: issue("Answer on the issue"),
            },
            EventKind::NeedsHuman { reason } => Self {
                headline: format!("{} needs a human", name(ticket)),
                details: vec![reason.clone()],
                link: issue("Open the issue"),
            },
            EventKind::BudgetExceeded {
                scope,
                spent,
                limit,
            } => Self {
                headline: match scope {
                    BudgetScope::Ticket => format!("{} spent its budget", name(ticket)),
                    BudgetScope::Daily => "The daily budget is spent".to_owned(),
                    BudgetScope::Milestone => "A milestone's budget is spent".to_owned(),
                },
                details: vec![format!("{} spent of {}", dollars(*spent), dollars(*limit))],
                link: issue("Open the issue"),
            },
            EventKind::MilestoneStuck {
                repo,
                milestone,
                reason,
            } => Self {
                headline: format!("Milestone {milestone} of {} is stuck", repo.path),
                details: vec![reason.clone()],
                link: None,
            },
            EventKind::ReleasePullRequestOpened { repo, version, url } => Self {
                headline: format!("{} {version} is ready to merge", repo.path),
                details: Vec::new(),
                link: Some(Link {
                    label: "Review the pull request",
                    url: url.clone(),
                }),
            },
            EventKind::ReleasePublished { repo, version, url } => Self {
                headline: format!("{} {version} is released", repo.path),
                details: Vec::new(),
                link: Some(Link {
                    label: "Release notes",
                    url: url.clone(),
                }),
            },
            // Listed rather than matched with `_`, so a new event a person must act on cannot
            // go unannounced: it fails to compile here until it has a message.
            EventKind::TicketObserved { .. }
            | EventKind::StateChanged { .. }
            | EventKind::RunStarted { .. }
            | EventKind::Engine { .. }
            | EventKind::RunEnded { .. }
            | EventKind::ReplyReceived { .. }
            | EventKind::BranchPushed { .. }
            | EventKind::PullRequestOpened { .. }
            | EventKind::CiRerun
            | EventKind::VerdictPosted { .. }
            | EventKind::AutoMergeEnabled
            | EventKind::MilestoneClosed { .. } => return None,
        };
        Some(message.cut_details())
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
        let mut body = vec![json!({
            "type": "TextBlock",
            "text": self.headline,
            "weight": "Bolder",
            "wrap": true,
        })];
        body.extend(
            self.details
                .iter()
                .map(|d| json!({"type": "TextBlock", "text": d, "wrap": true})),
        );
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

fn name(ticket: Option<&TicketId>) -> String {
    ticket.map_or_else(
        || "A ticket".to_owned(),
        |t| format!("{}#{}", t.repo.path, t.issue),
    )
}

fn dollars(amount: Usd) -> String {
    format!("${:.2}", amount.0)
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
    use domain::repo::{ForgeId, ForgeKind, RepoRef};
    use domain::run::RunId;
    use domain::ticket::IssueNumber;

    use super::*;

    fn forges() -> ForgeDirectory {
        ForgeDirectory::default().with(
            &ForgeId("github".into()),
            ForgeKind::Github,
            "https://github.com",
        )
    }

    fn event(kind: EventKind) -> Event {
        Event {
            at: "2026-12-13T10:00:00Z".parse().unwrap(),
            ticket: Some(TicketId {
                repo: RepoRef::new("github", "acme/shop"),
                issue: IssueNumber(42),
            }),
            run: Some(RunId("run-a".into())),
            kind,
        }
    }

    fn message(kind: EventKind) -> Message {
        Message::of(&event(kind), &forges()).unwrap()
    }

    fn issue_link(label: &'static str) -> Link {
        Link {
            label,
            url: "https://github.com/acme/shop/issues/42".into(),
        }
    }

    #[test]
    fn asks_the_questions_of_a_waiting_ticket_with_a_link_to_answer() {
        let kind = EventKind::WaitingForUser {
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
        let kind = EventKind::NeedsHuman {
            reason: "attempts spent".into(),
        };

        let message = message(kind);

        assert_eq!(
            message,
            Message {
                headline: "acme/shop#42 needs a human".into(),
                details: vec!["attempts spent".into()],
                link: Some(issue_link("Open the issue")),
            }
        );
    }

    #[test]
    fn names_the_budget_spent_by_its_scope() {
        let scopes = [
            (BudgetScope::Ticket, "acme/shop#42 spent its budget"),
            (BudgetScope::Daily, "The daily budget is spent"),
            (BudgetScope::Milestone, "A milestone's budget is spent"),
        ];

        for (scope, headline) in scopes {
            let message = message(EventKind::BudgetExceeded {
                scope,
                spent: Usd(10.5),
                limit: Usd(10.0),
            });

            assert_eq!(message.headline, headline, "{scope:?}");
            assert_eq!(message.details, ["$10.50 spent of $10.00"], "{scope:?}");
        }
    }

    #[test]
    fn says_why_a_milestone_is_stuck() {
        let kind = EventKind::MilestoneStuck {
            repo: RepoRef::new("github", "acme/billing"),
            milestone: "2.0.0".into(),
            reason: "closed with 2 open issues".into(),
        };

        let message = message(kind);

        assert_eq!(
            message,
            Message {
                headline: "Milestone 2.0.0 of acme/billing is stuck".into(),
                details: vec!["closed with 2 open issues".into()],
                link: None,
            }
        );
    }

    #[test]
    fn links_a_published_release_to_its_notes() {
        let kind = EventKind::ReleasePublished {
            repo: RepoRef::new("github", "acme/shop"),
            version: "1.2.0".into(),
            url: "https://github.com/acme/shop/releases/tag/1.2.0".into(),
        };

        let message = message(kind);

        assert_eq!(
            message,
            Message {
                headline: "acme/shop 1.2.0 is released".into(),
                details: vec![],
                link: Some(Link {
                    label: "Release notes",
                    url: "https://github.com/acme/shop/releases/tag/1.2.0".into(),
                }),
            }
        );
    }

    #[test]
    fn links_a_release_pull_request_for_a_person_to_merge() {
        let kind = EventKind::ReleasePullRequestOpened {
            repo: RepoRef::new("github", "acme/shop"),
            version: "1.2.0".into(),
            url: "https://github.com/acme/shop/pull/9".into(),
        };

        let message = message(kind);

        assert_eq!(
            message,
            Message {
                headline: "acme/shop 1.2.0 is ready to merge".into(),
                details: vec![],
                link: Some(Link {
                    label: "Review the pull request",
                    url: "https://github.com/acme/shop/pull/9".into(),
                }),
            }
        );
    }

    #[test]
    fn has_nothing_to_say_about_an_event_no_one_must_act_on() {
        let event = event(EventKind::AutoMergeEnabled);

        let message = Message::of(&event, &forges());

        assert_eq!(message, None);
    }

    #[test]
    fn links_no_issue_on_a_forge_it_does_not_know() {
        let event = event(EventKind::NeedsHuman { reason: "x".into() });

        let message = Message::of(&event, &ForgeDirectory::default()).unwrap();

        assert_eq!(message.link, None);
    }

    #[test]
    fn cuts_a_long_question_short() {
        let kind = EventKind::WaitingForUser {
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
