use domain::observation::CiRecord;
use domain::ports::forge::PullRequestState;
use domain::repo::RepoRef;
use domain::ticket::{Access, Account, Issue, IssueNumber, TicketState};

use super::*;

/// What a test makes the forges say, after everything the log holds unless it says when.
impl ForgeSnapshot {
    fn change(&mut self, ticket: TicketId, change: impl FnOnce(&mut TicketRecord)) {
        let observed = self.0.entry(ticket.clone()).or_insert_with(|| Observed {
            at: jiff::Timestamp::MAX,
            record: TicketRecord {
                ticket,
                title: "Add a --json flag".into(),
                tracked: None,
                status: None,
                pull_request: None,
            },
        });
        change(&mut observed.record);
    }

    pub fn set_tracked(&mut self, issues: &[Issue]) {
        for issue in issues {
            self.change(issue.ticket.clone(), |record| {
                record.title.clone_from(&issue.title);
                record.tracked = Some(issue.into());
            });
        }
    }

    pub fn set_pull_request(&mut self, ticket: TicketId, pull_request: PullRequestRecord) {
        self.change(ticket, |record| record.pull_request = Some(pull_request));
    }

    pub fn set_status(&mut self, ticket: TicketId, status: DependencyStatus) {
        self.change(ticket, |record| record.status = Some(status));
    }

    pub fn set_observed_at(&mut self, at: jiff::Timestamp) {
        for observed in self.0.values_mut() {
            observed.at = at;
        }
    }
}

pub fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github.com", "acme/shop"),
        issue: IssueNumber(issue),
    }
}

pub fn issue(number: u64, title: &str, state: TicketState) -> Issue {
    let author = Account {
        login: "ada".into(),
        access: Access::Write,
    };
    Issue {
        ticket: ticket(number),
        title: title.into(),
        body: String::new(),
        author: author.clone(),
        state,
        ready_by: Some(author),
        ready_at: None,
        state_since: None,
        depends_on: Vec::new(),
        unresolved_depends_on: Vec::new(),
        edited: None,
        profile_labels: vec![],
        labels: vec![],
    }
}

pub fn pull_request(issue: u64, state: PullRequestState) -> PullRequestRecord {
    PullRequestRecord {
        number: 70 + issue,
        url: format!("https://github.com/acme/shop/pull/{}", 70 + issue),
        state,
        ci: CiRecord::Green,
        auto_merge: false,
    }
}
