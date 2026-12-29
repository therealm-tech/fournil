//! Who may start a ticket and answer its questions.

use std::fmt;

use domain::repository::RepositorySettings;
use domain::ticket::{Comment, Issue};

use crate::comments;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ineligible {
    /// Issue templates apply labels for anyone: only a maintainer's `ready` counts.
    NotReadiedByMaintainer,
    AuthorNotAllowed,
}

impl fmt::Display for Ineligible {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotReadiedByMaintainer => "fournil::ready was not set by a maintainer",
            Self::AuthorNotAllowed => "the issue's author is not an allowed author",
        })
    }
}

/// Whether fournil may work on the issue at all, whatever its state.
///
/// # Errors
///
/// The first reason it may not.
pub fn eligibility(issue: &Issue, repository: &RepositorySettings) -> Result<(), Ineligible> {
    let readied = issue
        .ready_by
        .as_ref()
        .is_some_and(|account| account.access.is_maintainer());
    if !readied || issue.ready_at.is_none() {
        return Err(Ineligible::NotReadiedByMaintainer);
    }
    if let Some(allowed) = &repository.allowed_authors
        && !allowed.contains(&issue.author.login)
    {
        return Err(Ineligible::AuthorNotAllowed);
    }
    Ok(())
}

/// The replies maintainers posted after `after`, fournil's own comments left out. The issue's
/// author counts only as one of them: an agent follows the replies, and anyone can open an issue.
#[must_use]
pub fn trusted_replies(comments: &[Comment], after: jiff::Timestamp) -> Vec<Comment> {
    comments
        .iter()
        .filter(|c| c.created_at > after)
        .filter(|c| c.author.access.is_maintainer())
        .filter(|c| !comments::is_fournils(c))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use domain::repo::RepoRef;
    use domain::ticket::{Access, Account, IssueNumber, TicketId, TicketState};

    use super::*;

    fn account(login: &str, access: Access) -> Account {
        Account {
            login: login.into(),
            access,
        }
    }

    fn at(hour: i8) -> jiff::Timestamp {
        jiff::civil::date(2026, 12, 13)
            .at(hour, 0, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
    }

    fn issue() -> Issue {
        Issue {
            ticket: TicketId {
                repo: RepoRef::new("github.com", "acme/shop"),
                issue: IssueNumber(1),
            },
            title: "Add a cart".into(),
            body: String::new(),
            author: account("reporter", Access::Read),
            state: TicketState::Ready,
            ready_by: Some(account("maintainer", Access::Triage)),
            ready_at: Some(at(8)),
            state_since: Some(at(8)),
            depends_on: vec![],
            unresolved_depends_on: vec![],
            edited: None,
            profile_labels: vec![],
            labels: vec![],
        }
    }

    fn repository(allowed_authors: Option<Vec<String>>) -> RepositorySettings {
        RepositorySettings {
            allowed_authors,
            ..RepositorySettings::default()
        }
    }

    fn comment(login: &str, access: Access, hour: i8, body: &str) -> Comment {
        Comment {
            id: hour.unsigned_abs().into(),
            author: account(login, access),
            body: body.into(),
            created_at: at(hour),
        }
    }

    #[test]
    fn accepts_an_issue_readied_by_a_maintainer() {
        let issue = issue();

        let result = eligibility(&issue, &repository(None));

        assert_eq!(result, Ok(()));
    }

    #[test]
    fn refuses_a_ready_label_applied_by_someone_without_triage_access() {
        let issue = Issue {
            ready_by: Some(account("anyone", Access::Read)),
            ..issue()
        };

        let result = eligibility(&issue, &repository(None));

        assert_eq!(result, Err(Ineligible::NotReadiedByMaintainer));
    }

    #[test]
    fn refuses_a_ticket_whose_ready_label_has_no_known_author() {
        let issue = Issue {
            ready_by: None,
            ..issue()
        };

        let result = eligibility(&issue, &repository(None));

        assert_eq!(result, Err(Ineligible::NotReadiedByMaintainer));
    }

    #[test]
    fn restricts_tickets_to_the_allowed_authors_when_set() {
        let issue = issue();

        let results = [
            eligibility(&issue, &repository(Some(vec!["reporter".into()]))),
            eligibility(&issue, &repository(Some(vec!["someone".into()]))),
        ];

        assert_eq!(results, [Ok(()), Err(Ineligible::AuthorNotAllowed)]);
    }

    #[test]
    fn trusts_replies_after_the_question_from_maintainers_only() {
        let comments = [
            comment("maintainer", Access::Write, 9, "too early"),
            comment("reporter", Access::Read, 11, "from the author"),
            comment("maintainer", Access::Write, 12, "from a maintainer"),
            comment("passer-by", Access::Read, 13, "from a stranger"),
            comment("bot", Access::Write, 14, &comments::reminder("reporter")),
        ];

        let replies = trusted_replies(&comments, at(10));

        let bodies: Vec<_> = replies.iter().map(|c| c.body.as_str()).collect();
        assert_eq!(bodies, ["from a maintainer"]);
    }
}
