//! Who may start a ticket and answer its questions.

use std::fmt;

use domain::config::RepositoryConfig;
use domain::ticket::{Comment, Issue};

use crate::comments;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ineligible {
    /// Issue templates apply labels for anyone: only a maintainer's `ready` counts.
    NotReadiedByMaintainer,
    NoMilestone,
    AuthorNotAllowed,
}

impl fmt::Display for Ineligible {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotReadiedByMaintainer => "fournil::ready was not set by a maintainer",
            Self::NoMilestone => "the issue has no milestone",
            Self::AuthorNotAllowed => "the issue's author is not an allowed author",
        })
    }
}

/// Whether fournil may work on the issue at all, whatever its state.
///
/// # Errors
///
/// The first reason it may not.
pub fn eligibility(issue: &Issue, repository: &RepositoryConfig) -> Result<(), Ineligible> {
    let readied = issue
        .ready_by
        .as_ref()
        .is_some_and(|account| account.access.is_maintainer());
    if !readied || issue.ready_at.is_none() {
        return Err(Ineligible::NotReadiedByMaintainer);
    }
    if issue.milestone.is_none() {
        return Err(Ineligible::NoMilestone);
    }
    if let Some(allowed) = &repository.allowed_authors
        && !allowed.contains(&issue.author.login)
    {
        return Err(Ineligible::AuthorNotAllowed);
    }
    Ok(())
}

/// The replies posted after `after` by the issue's author or a maintainer, fournil's own
/// comments left out.
#[must_use]
pub fn trusted_replies(
    issue: &Issue,
    comments: &[Comment],
    after: jiff::Timestamp,
) -> Vec<Comment> {
    comments
        .iter()
        .filter(|c| c.created_at > after)
        .filter(|c| c.author.login == issue.author.login || c.author.access.is_maintainer())
        .filter(|c| !comments::is_fournils(c))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use domain::repo::RepoRef;
    use domain::ticket::{Access, Account, IssueNumber, Milestone, TicketId, TicketState};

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
                repo: RepoRef::new("github", "acme/shop"),
                issue: IssueNumber(1),
            },
            title: "Add a cart".into(),
            body: String::new(),
            author: account("reporter", Access::Read),
            state: TicketState::Ready,
            ready_by: Some(account("maintainer", Access::Triage)),
            ready_at: Some(at(8)),
            milestone: Some(Milestone {
                id: 1,
                title: "1.2.0".into(),
                open: true,
                open_issues: 1,
                closed_issues: 0,
            }),
            depends_on: vec![],
            unresolved_depends_on: vec![],
            profile_labels: vec![],
        }
    }

    fn repository(allowed_authors: Option<Vec<String>>) -> RepositoryConfig {
        let mut repository: RepositoryConfig =
            serde_json::from_value(serde_json::json!({"forge": "github", "path": "acme/shop"}))
                .unwrap();
        repository.allowed_authors = allowed_authors;
        repository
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
    fn accepts_an_issue_readied_by_a_maintainer_with_a_milestone() {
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
    fn refuses_an_issue_without_a_milestone() {
        let issue = Issue {
            milestone: None,
            ..issue()
        };

        let result = eligibility(&issue, &repository(None));

        assert_eq!(result, Err(Ineligible::NoMilestone));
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
    fn trusts_replies_after_the_question_from_the_author_or_a_maintainer_only() {
        let comments = [
            comment("reporter", Access::Read, 9, "too early"),
            comment("reporter", Access::Read, 11, "from the author"),
            comment("maintainer", Access::Write, 12, "from a maintainer"),
            comment("passer-by", Access::Read, 13, "from a stranger"),
            comment("bot", Access::Write, 14, &comments::reminder("reporter")),
        ];

        let replies = trusted_replies(&issue(), &comments, at(10));

        let bodies: Vec<_> = replies.iter().map(|c| c.body.as_str()).collect();
        assert_eq!(bodies, ["from the author", "from a maintainer"]);
    }
}
