use std::fmt::Write;

use domain::budget::Unit;
use domain::config::ChatKind;
use domain::event::{
    ConnectionExpiring, DailyBudgetExceeded, EventKind, MilestoneBudgetExceeded, MilestoneStuck,
    QuestionsPosted, ReleasePublished, ReleasePullRequestOpened, Spending, Ticket,
    TicketBudgetExceeded, TicketEscalated,
};
use domain::repo::ForgeDirectory;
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
    pub(crate) fn of(kind: &EventKind, forges: &ForgeDirectory) -> Option<Self> {
        let issue = |ticket: &Ticket, label| issue_link(forges, ticket, label);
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
            EventKind::TicketBudgetExceeded(TicketBudgetExceeded { ticket, spending }) => Self {
                headline: format!("{} spent its budget", name(ticket)),
                details: vec![spent(spending)],
                link: issue(ticket, "Open the issue"),
            },
            EventKind::DailyBudgetExceeded(DailyBudgetExceeded {
                profile, spending, ..
            }) => Self {
                headline: match profile {
                    Some(profile) => format!("The daily budget of profile {profile} is spent"),
                    None => "The daily budget is spent".to_owned(),
                },
                details: vec![spent(spending)],
                link: None,
            },
            EventKind::MilestoneBudgetExceeded(exceeded) => Self::milestone_budget(exceeded),
            EventKind::MilestoneStuck(MilestoneStuck {
                repository,
                milestone,
                reason,
            }) => Self {
                headline: format!(
                    "Milestone {milestone} of {} is stuck",
                    repository.repository
                ),
                details: vec![reason.clone()],
                link: None,
            },
            EventKind::ReleasePullRequestOpened(ReleasePullRequestOpened {
                repository,
                version,
                url,
                ..
            }) => Self {
                headline: format!("{} {version} is ready to merge", repository.repository),
                details: Vec::new(),
                link: Some(Link {
                    label: "Review the pull request",
                    url: url.clone(),
                }),
            },
            EventKind::ReleasePublished(ReleasePublished {
                repository,
                version,
                url,
            }) => Self {
                headline: format!("{} {version} is released", repository.repository),
                details: Vec::new(),
                link: Some(Link {
                    label: "Release notes",
                    url: url.clone(),
                }),
            },
            EventKind::ConnectionExpiring(expiring) => Self::expiring(expiring),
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
            | EventKind::CiRestarted(_)
            | EventKind::MilestoneClosed(_)
            | EventKind::MessagePosted(_)
            | EventKind::MessageRead(_) => return None,
        };
        Some(message.cut_details())
    }

    fn milestone_budget(exceeded: &MilestoneBudgetExceeded) -> Self {
        let MilestoneBudgetExceeded {
            repository,
            milestone,
            profile,
            spending,
        } = exceeded;
        Self {
            headline: match profile {
                Some(profile) => format!(
                    "Milestone {milestone} of {} spent the budget of profile {profile}",
                    repository.repository
                ),
                None => format!(
                    "Milestone {milestone} of {} spent its budget",
                    repository.repository
                ),
            },
            details: vec![spent(spending)],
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

fn issue_link(forges: &ForgeDirectory, ticket: &Ticket, label: &'static str) -> Option<Link> {
    forges
        .issue_url(&ticket.id())
        .map(|url| Link { label, url })
}

fn name(ticket: &Ticket) -> String {
    format!("{}#{}", ticket.repository, ticket.issue)
}

fn spent(spending: &Spending) -> String {
    match spending.unit {
        Unit::Usd => {
            let dollars = |n: &serde_json::Number| n.as_f64().unwrap_or_default();
            format!(
                "${:.2} spent of ${:.2}",
                dollars(&spending.spent),
                dollars(&spending.limit)
            )
        }
        Unit::Tokens => {
            let tokens = |n: &serde_json::Number| grouped(n.as_u64().unwrap_or_default());
            format!(
                "{} tokens spent of {}",
                tokens(&spending.spent),
                tokens(&spending.limit)
            )
        }
    }
}

/// `2400000` as `2,400,000`.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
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
    use domain::budget::{Amount, Tokens};
    use domain::event::{AutoMergeEnabled, ReleaseNoteSource, Repository};
    use domain::repo::{ForgeId, ForgeKind};
    use domain::run::Usd;

    use super::*;

    fn forges() -> ForgeDirectory {
        ForgeDirectory::default().with(
            &ForgeId("github".into()),
            ForgeKind::Github,
            "https://github.com",
        )
    }

    fn ticket() -> Ticket {
        Ticket {
            forge: "github".into(),
            repository: "acme/shop".into(),
            issue: 42,
        }
    }

    fn repository(path: &str) -> Repository {
        Repository {
            forge: "github".into(),
            repository: path.into(),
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
        Message::of(&kind.into(), &forges()).unwrap()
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
        Spending::new(Amount::Usd(Usd(10.5)), Amount::Usd(Usd(10.0)))
    }

    #[test]
    fn says_how_many_tokens_a_budget_in_tokens_spent() {
        let kind = TicketBudgetExceeded {
            ticket: ticket(),
            spending: Spending::new(
                Amount::Tokens(Tokens(2_400_000)),
                Amount::Tokens(Tokens(2_000_000)),
            ),
        };

        let message = message(kind);

        assert_eq!(message.details, ["2,400,000 tokens spent of 2,000,000"]);
    }

    #[test]
    fn names_the_budget_spent_by_its_scope() {
        let spent: [(EventKind, &str); 3] = [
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
                    profile: None,
                    spending: dollars(),
                }
                .into(),
                "The daily budget is spent",
            ),
            (
                MilestoneBudgetExceeded {
                    repository: repository("acme/shop"),
                    milestone: "1.2.0".into(),
                    profile: None,
                    spending: dollars(),
                }
                .into(),
                "Milestone 1.2.0 of acme/shop spent its budget",
            ),
        ];

        for (kind, headline) in spent {
            let message = message(kind);

            assert_eq!(message.headline, headline);
            assert_eq!(message.details, ["$10.50 spent of $10.00"], "{headline}");
        }
    }

    #[test]
    fn says_why_a_milestone_is_stuck() {
        let kind = MilestoneStuck {
            repository: repository("acme/billing"),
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
    fn links_a_published_release_to_its_notes() {
        let kind = ReleasePublished {
            repository: repository("acme/shop"),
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
        let kind = ReleasePullRequestOpened {
            repository: repository("acme/shop"),
            version: "1.2.0".into(),
            run_id: "run-a".into(),
            pull_request: 9,
            url: "https://github.com/acme/shop/pull/9".into(),
            note: Some(ReleaseNoteSource::Releaser),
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
        let kind = EventKind::from(AutoMergeEnabled {
            ticket: ticket(),
            pull_request: 7,
        });

        let message = Message::of(&kind, &forges());

        assert_eq!(message, None);
    }

    #[test]
    fn links_no_issue_on_a_forge_it_does_not_know() {
        let kind = escalated();

        let message = Message::of(&kind, &ForgeDirectory::default()).unwrap();

        assert_eq!(message.link, None);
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
