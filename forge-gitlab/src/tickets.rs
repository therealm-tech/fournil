use std::collections::HashMap;

use domain::ports::forge::Tickets;
use domain::ports::{PortError, PortResult};
use domain::repo::{DependencyRef, RepoRef, parse_depends_on};
use domain::ticket::{
    Comment, DependencyStatus, Issue, IssueNumber, Milestone, ProfileLabel, TicketDraft, TicketId,
    TicketState, profile_of_label,
};
use serde_json::json;
use tracing::{debug, info};

use crate::model::{
    self, IssueStatistics, LabelEvent, LinkedIssue, MergeRequest, MilestoneRef, Note,
};
use crate::transport::{Method, Transport};
use crate::{Accounts, GitlabForge};

/// The only kind of GitLab issue link that orders work: the linked issue must land first.
const BLOCKED_BY: &str = "is_blocked_by";

impl<T: Transport> GitlabForge<T> {
    fn issue_path(&self, ticket: &TicketId) -> PortResult<String> {
        Ok(format!(
            "{}/issues/{}",
            self.project(&ticket.repo)?,
            ticket.issue
        ))
    }

    async fn milestone(&self, project: &str, milestone: &MilestoneRef) -> PortResult<Milestone> {
        let stats: IssueStatistics = self
            .api
            .get(
                &format!("{project}/issues_statistics"),
                &[("milestone", &milestone.title)],
            )
            .await?;
        Ok(Milestone {
            id: milestone.id,
            title: milestone.title.clone(),
            open: milestone.state == "active",
            open_issues: stats.statistics.counts.opened,
            closed_issues: stats.statistics.counts.closed,
        })
    }

    async fn tracked_issue(
        &self,
        repo: &RepoRef,
        project: &str,
        issue: model::Issue,
        accounts: &mut Accounts<'_, T>,
        milestones: &mut HashMap<u64, Milestone>,
    ) -> PortResult<Option<Issue>> {
        let path = format!("{project}/issues/{}", issue.iid);
        let events: Vec<LabelEvent> = self
            .api
            .get_all(&format!("{path}/resource_label_events"), &[])
            .await?;
        let Some(state) = resolve_state(&issue.labels, &events) else {
            return Ok(None);
        };
        let ready = last_added(&events, &TicketState::Ready.label());
        let ready_by = match ready.and_then(|e| e.user.as_ref()) {
            Some(user) => Some(accounts.get(user).await?),
            None => None,
        };
        let mut profile_labels = Vec::new();
        for label in &issue.labels {
            let Some(name) = profile_of_label(label) else {
                continue;
            };
            let applied_by = match last_added(&events, label).and_then(|e| e.user.as_ref()) {
                Some(user) => Some(accounts.get(user).await?),
                None => None,
            };
            profile_labels.push(ProfileLabel {
                name: name.to_owned(),
                applied_by,
            });
        }
        let milestone = match &issue.milestone {
            Some(m) if m.project_id.is_some() => {
                if let std::collections::hash_map::Entry::Vacant(entry) = milestones.entry(m.id) {
                    entry.insert(self.milestone(project, m).await?);
                }
                milestones.get(&m.id).cloned()
            }
            Some(m) => {
                debug!(issue = issue.iid, milestone = %m.title, "a group milestone is not a release of the project");
                None
            }
            None => None,
        };
        let links: Vec<LinkedIssue> = self.api.get_all(&format!("{path}/links"), &[]).await?;
        let (depends_on, unresolved_depends_on) =
            self.dependencies(repo, issue.description.as_deref().unwrap_or(""), &links);
        Ok(Some(Issue {
            ticket: TicketId {
                repo: repo.clone(),
                issue: IssueNumber(issue.iid),
            },
            author: accounts.get(&issue.author).await?,
            title: issue.title,
            body: issue.description.unwrap_or_default(),
            state,
            ready_by,
            ready_at: ready.map(|e| e.created_at),
            milestone,
            depends_on,
            unresolved_depends_on,
            profile_labels,
        }))
    }

    /// The `Depends-on:` entries of the body, then the issues that block this one; and the
    /// entries that name no issue of a configured forge.
    fn dependencies(
        &self,
        repo: &RepoRef,
        body: &str,
        links: &[LinkedIssue],
    ) -> (Vec<TicketId>, Vec<String>) {
        let mut resolved = Vec::new();
        let mut unresolved = Vec::new();
        for entry in parse_depends_on(body) {
            match self.directory.resolve(&entry, repo) {
                Some(ticket) => resolved.push(ticket),
                None => unresolved.push(match entry {
                    DependencyRef::Url(url) => url,
                    DependencyRef::Issue(issue) => format!("#{issue}"),
                    DependencyRef::Path { path, issue } => format!("{path}#{issue}"),
                }),
            }
        }
        for link in links.iter().filter(|l| l.link_type == BLOCKED_BY) {
            let path = link
                .references
                .full
                .rsplit_once('#')
                .map_or(repo.path.as_str(), |(path, _)| path);
            resolved.push(TicketId {
                repo: self.repo(if path.is_empty() { &repo.path } else { path }),
                issue: IssueNumber(link.iid),
            });
        }
        let mut seen = std::collections::HashSet::new();
        resolved.retain(|t| seen.insert(t.clone()));
        (resolved, unresolved)
    }

    fn comment_from(note: Note, author: domain::ticket::Account) -> Comment {
        Comment {
            id: note.id,
            author,
            body: note.body,
            created_at: note.created_at,
        }
    }
}

/// The issue's `fournil::*` state. Without scoped labels, which only some GitLab tiers offer,
/// a person can leave several: the one applied last wins.
fn resolve_state(labels: &[String], events: &[LabelEvent]) -> Option<TicketState> {
    labels
        .iter()
        .filter_map(|label| {
            let state = TicketState::from_label(label)?;
            Some((last_added(events, label).map(|e| e.created_at), state))
        })
        .max_by_key(|(at, _)| *at)
        .map(|(_, state)| state)
}

fn last_added<'a>(events: &'a [LabelEvent], label: &str) -> Option<&'a LabelEvent> {
    events
        .iter()
        .filter(|e| e.action == "add" && e.label.as_ref().is_some_and(|l| l.name == label))
        .max_by_key(|e| e.created_at)
}

impl<T: Transport> Tickets for GitlabForge<T> {
    async fn tracked_issues(&self, repo: &RepoRef) -> PortResult<Vec<Issue>> {
        let project = self.project(repo)?;
        let issues: Vec<model::Issue> = self
            .api
            .get_all(&format!("{project}/issues"), &[("state", "opened")])
            .await?;
        let mut accounts = Accounts::new(self, &project);
        let mut milestones = HashMap::new();
        let mut tracked = Vec::new();
        for issue in issues {
            if !issue
                .labels
                .iter()
                .any(|l| TicketState::from_label(l).is_some())
            {
                continue;
            }
            if let Some(issue) = self
                .tracked_issue(repo, &project, issue, &mut accounts, &mut milestones)
                .await?
            {
                tracked.push(issue);
            }
        }
        debug!(%repo, count = tracked.len(), "read the tracked issues");
        Ok(tracked)
    }

    async fn dependency(&self, target: &TicketId) -> PortResult<DependencyStatus> {
        let path = self.issue_path(target)?;
        let issue: model::Issue = self.api.get(&path, &[]).await?;
        let status = if issue.state == "opened" {
            DependencyStatus::Open
        } else if issue.moved_to_id.is_some() || issue.duplicated_to_id.is_some() {
            DependencyStatus::NotPlanned
        } else {
            let closing: Vec<MergeRequest> =
                self.api.get_all(&format!("{path}/closed_by"), &[]).await?;
            let merged = if closing.iter().any(|mr| mr.state == "merged") {
                true
            } else {
                let branch = target.branch();
                let own: Vec<MergeRequest> = self
                    .api
                    .get(
                        &format!("{}/merge_requests", self.project(&target.repo)?),
                        &[("source_branch", &branch), ("state", "merged")],
                    )
                    .await?;
                !own.is_empty()
            };
            if merged {
                DependencyStatus::Merged
            } else {
                DependencyStatus::Closed
            }
        };
        debug!(%target, ?status, "read a dependency");
        Ok(status)
    }

    async fn set_state(&self, ticket: &TicketId, state: TicketState) -> PortResult<()> {
        let others: Vec<String> = TicketState::ALL
            .into_iter()
            .filter(|s| *s != state)
            .map(TicketState::label)
            .collect();
        self.api
            .write(
                Method::Put,
                &self.issue_path(ticket)?,
                json!({"add_labels": state.label(), "remove_labels": others.join(",")}),
            )
            .await?;
        info!(%ticket, %state, "set the ticket's state");
        Ok(())
    }

    async fn comment(&self, ticket: &TicketId, body: &str) -> PortResult<Comment> {
        let project = self.project(&ticket.repo)?;
        let note: Note = self
            .api
            .send(
                Method::Post,
                &format!("{}/notes", self.issue_path(ticket)?),
                json!({"body": body}),
            )
            .await?;
        let author = self.account(&project, &note.author).await?;
        debug!(%ticket, note = note.id, "commented on the issue");
        Ok(Self::comment_from(note, author))
    }

    async fn comments(
        &self,
        ticket: &TicketId,
        since: Option<jiff::Timestamp>,
    ) -> PortResult<Vec<Comment>> {
        let project = self.project(&ticket.repo)?;
        let notes: Vec<Note> = self
            .api
            .get_all(
                &format!("{}/notes", self.issue_path(ticket)?),
                &[("sort", "asc"), ("order_by", "created_at")],
            )
            .await?;
        let mut accounts = Accounts::new(self, &project);
        let mut comments = Vec::new();
        for note in notes {
            if note.system || since.is_some_and(|since| note.created_at <= since) {
                continue;
            }
            let author = accounts.get(&note.author).await?;
            comments.push(Self::comment_from(note, author));
        }
        Ok(comments)
    }

    async fn close(&self, ticket: &TicketId) -> PortResult<()> {
        self.api
            .write(
                Method::Put,
                &self.issue_path(ticket)?,
                json!({"state_event": "close"}),
            )
            .await?;
        info!(%ticket, "closed the issue");
        Ok(())
    }

    async fn create(&self, draft: &TicketDraft) -> PortResult<TicketId> {
        let project = self.project(&draft.repo)?;
        let body = draft
            .body(&self.directory)
            .map_err(|e| PortError::Other(Box::new(e)))?;
        let milestones: Vec<MilestoneRef> = self
            .api
            .get(
                &format!("{project}/milestones"),
                &[("title", &draft.milestone)],
            )
            .await?;
        let milestone = milestones.first().ok_or_else(|| {
            PortError::NotFound(format!(
                "the milestone {} of {}",
                draft.milestone, draft.repo
            ))
        })?;
        let issue: model::Issue = self
            .api
            .send(
                Method::Post,
                &format!("{project}/issues"),
                json!({"title": draft.title, "description": body, "milestone_id": milestone.id}),
            )
            .await?;
        let ticket = TicketId {
            repo: draft.repo.clone(),
            issue: IssueNumber(issue.iid),
        };
        info!(%ticket, "opened the issue");
        Ok(ticket)
    }

    async fn milestones(&self, repo: &RepoRef) -> PortResult<Vec<Milestone>> {
        let project = self.project(repo)?;
        let refs: Vec<MilestoneRef> = self
            .api
            .get_all(&format!("{project}/milestones"), &[])
            .await?;
        let mut milestones = Vec::with_capacity(refs.len());
        for milestone in &refs {
            milestones.push(self.milestone(&project, milestone).await?);
        }
        Ok(milestones)
    }
}

#[cfg(test)]
mod tests {
    use domain::ticket::{Access, Account};
    use serde_json::json;

    use super::*;
    use crate::api::tests::route;
    use crate::test_support::{PROJECT, forge, member, shop, ticket, user};

    fn reference(path: &str, iid: u64) -> String {
        format!("{path}#{iid}")
    }

    fn issue(iid: u64, labels: &[&str], body: &str) -> serde_json::Value {
        json!({
            "iid": iid,
            "title": format!("issue {iid}"),
            "description": body,
            "state": "opened",
            "labels": labels,
            "author": user(7, "alice"),
            "milestone": {"id": 31, "title": "1.2.0", "state": "active", "project_id": 1},
            "moved_to_id": null,
            "duplicated_to_id": null,
        })
    }

    fn label_event(
        user_id: u64,
        username: &str,
        label: &str,
        action: &str,
        at: &str,
    ) -> serde_json::Value {
        json!({"user": user(user_id, username), "created_at": at, "label": {"name": label}, "action": action})
    }

    fn statistics(opened: u32, closed: u32) -> serde_json::Value {
        json!({"statistics": {"counts": {"all": opened + closed, "opened": opened, "closed": closed}}})
    }

    #[tokio::test]
    async fn reads_a_tracked_issue_with_who_made_it_ready_and_its_milestone() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/issues?state=opened&per_page=100"),
                json!([
                    issue(4, &["bug", "fournil::ready"], "Do it."),
                    issue(5, &["bug"], "")
                ]),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/resource_label_events?per_page=100"),
                json!([label_event(
                    9,
                    "bob",
                    "fournil::ready",
                    "add",
                    "2026-12-01T10:00:00Z"
                )]),
            ),
            member(9, Some(30)),
            member(7, None),
            route(
                &format!("GET {PROJECT}/issues_statistics?milestone=1.2.0"),
                statistics(3, 2),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/links?per_page=100"),
                json!([]),
            ),
        ]);

        let issues = forge.tracked_issues(&shop()).await.unwrap();

        assert_eq!(
            issues,
            [Issue {
                ticket: ticket(4),
                title: "issue 4".into(),
                body: "Do it.".into(),
                author: Account {
                    login: "alice".into(),
                    access: Access::None
                },
                state: TicketState::Ready,
                ready_by: Some(Account {
                    login: "bob".into(),
                    access: Access::Write
                }),
                ready_at: Some("2026-12-01T10:00:00Z".parse().unwrap()),
                milestone: Some(Milestone {
                    id: 31,
                    title: "1.2.0".into(),
                    open: true,
                    open_issues: 3,
                    closed_issues: 2,
                }),
                depends_on: vec![],
                unresolved_depends_on: vec![],
                profile_labels: vec![],
            }]
        );
    }

    #[tokio::test]
    async fn keeps_the_state_applied_last_when_an_issue_carries_several() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/issues?state=opened&per_page=100"),
                json!([issue(4, &["fournil::running", "fournil::ready"], "")]),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/resource_label_events?per_page=100"),
                json!([
                    label_event(9, "bob", "fournil::ready", "add", "2026-12-01T10:00:00Z"),
                    label_event(9, "bob", "fournil::running", "add", "2026-12-01T11:00:00Z"),
                    label_event(9, "bob", "fournil::ready", "add", "2026-12-02T09:00:00Z"),
                ]),
            ),
            member(9, Some(40)),
            member(7, Some(40)),
            route(
                &format!("GET {PROJECT}/issues_statistics?milestone=1.2.0"),
                statistics(1, 0),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/links?per_page=100"),
                json!([]),
            ),
        ]);

        let issues = forge.tracked_issues(&shop()).await.unwrap();

        assert_eq!(issues[0].state, TicketState::Ready);
        assert_eq!(
            issues[0].ready_at,
            Some("2026-12-02T09:00:00Z".parse().unwrap())
        );
    }

    #[tokio::test]
    async fn reads_each_profile_label_with_who_added_it_last() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/issues?state=opened&per_page=100"),
                json!([issue(4, &["fournil::queued", "fournil::profile::fast"], "")]),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/resource_label_events?per_page=100"),
                json!([
                    label_event(
                        8,
                        "eve",
                        "fournil::profile::fast",
                        "add",
                        "2026-12-01T10:00:00Z"
                    ),
                    label_event(
                        9,
                        "bob",
                        "fournil::profile::fast",
                        "add",
                        "2026-12-02T10:00:00Z"
                    ),
                ]),
            ),
            member(9, Some(40)),
            member(7, Some(40)),
            route(
                &format!("GET {PROJECT}/issues_statistics?milestone=1.2.0"),
                statistics(1, 0),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/links?per_page=100"),
                json!([]),
            ),
        ]);

        let issues = forge.tracked_issues(&shop()).await.unwrap();

        let label = &issues[0].profile_labels[0];
        assert_eq!(label.name, "fast");
        assert_eq!(
            label.applied_by.as_ref().map(|a| a.login.as_str()),
            Some("bob")
        );
        assert!(label.counts());
    }

    #[tokio::test]
    async fn merges_depends_on_with_blocking_links_and_keeps_unknown_urls_as_written() {
        let body = "Depends-on: #2, acme/billing#7, https://elsewhere.example/x/-/issues/1";
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/issues?state=opened&per_page=100"),
                json!([issue(4, &["fournil::queued"], body)]),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/resource_label_events?per_page=100"),
                json!([]),
            ),
            member(7, Some(30)),
            route(
                &format!("GET {PROJECT}/issues_statistics?milestone=1.2.0"),
                statistics(1, 0),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/links?per_page=100"),
                json!([
                    {"iid": 2, "link_type": "is_blocked_by", "references": {"full": reference("acme/shop", 2)}},
                    {"iid": 3, "link_type": "is_blocked_by", "references": {"full": reference("platform/auth", 3)}},
                    {"iid": 8, "link_type": "relates_to", "references": {"full": reference("acme/shop", 8)}},
                    {"iid": 9, "link_type": "blocks", "references": {"full": reference("acme/shop", 9)}},
                ]),
            ),
        ]);

        let issues = forge.tracked_issues(&shop()).await.unwrap();

        let ids: Vec<String> = issues[0]
            .depends_on
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            ids,
            [
                "corp:acme/shop#2",
                "corp:acme/billing#7",
                "corp:platform/auth#3"
            ]
        );
        assert_eq!(
            issues[0].unresolved_depends_on,
            ["https://elsewhere.example/x/-/issues/1"]
        );
    }

    #[tokio::test]
    async fn leaves_out_the_milestone_of_a_group() {
        let mut grouped = issue(4, &["fournil::ready"], "");
        grouped["milestone"] =
            json!({"id": 50, "title": "2.0.0", "state": "active", "group_id": 3});
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/issues?state=opened&per_page=100"),
                json!([grouped]),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/resource_label_events?per_page=100"),
                json!([]),
            ),
            member(7, Some(30)),
            route(
                &format!("GET {PROJECT}/issues/4/links?per_page=100"),
                json!([]),
            ),
        ]);

        let issues = forge.tracked_issues(&shop()).await.unwrap();

        assert_eq!(issues[0].milestone, None);
    }

    #[tokio::test]
    async fn replaces_every_other_state_label_in_one_update() {
        let others = TicketState::ALL
            .into_iter()
            .filter(|s| *s != TicketState::Queued)
            .map(TicketState::label)
            .collect::<Vec<_>>()
            .join(",");
        let forge = forge(vec![
            route(&format!("PUT {PROJECT}/issues/4"), json!({}))
                .expecting(json!({"add_labels": "fournil::queued", "remove_labels": others})),
        ]);

        let result = forge.set_state(&ticket(4), TicketState::Queued).await;

        assert!(result.is_ok(), "{result:?}");
    }

    fn closed(iid: u64) -> serde_json::Value {
        let mut issue = issue(iid, &[], "");
        issue["state"] = json!("closed");
        issue
    }

    #[tokio::test]
    async fn reports_an_open_dependency() {
        let forge = forge(vec![route(
            &format!("GET {PROJECT}/issues/2"),
            issue(2, &[], ""),
        )]);

        let status = forge.dependency(&ticket(2)).await.unwrap();

        assert_eq!(status, DependencyStatus::Open);
    }

    #[tokio::test]
    async fn reports_a_dependency_closed_by_a_merged_merge_request_as_merged() {
        let forge = forge(vec![
            route(&format!("GET {PROJECT}/issues/2"), closed(2)),
            route(
                &format!("GET {PROJECT}/issues/2/closed_by?per_page=100"),
                json!([merge_request(11, "merged")]),
            ),
        ]);

        let status = forge.dependency(&ticket(2)).await.unwrap();

        assert_eq!(status, DependencyStatus::Merged);
    }

    #[tokio::test]
    async fn reports_a_dependency_whose_fournil_branch_merged_as_merged() {
        let forge = forge(vec![
            route(&format!("GET {PROJECT}/issues/2"), closed(2)),
            route(
                &format!("GET {PROJECT}/issues/2/closed_by?per_page=100"),
                json!([]),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests?source_branch=fournil/2&state=merged"),
                json!([merge_request(11, "merged")]),
            ),
        ]);

        let status = forge.dependency(&ticket(2)).await.unwrap();

        assert_eq!(status, DependencyStatus::Merged);
    }

    #[tokio::test]
    async fn reports_a_dependency_closed_without_a_merge_as_closed() {
        let forge = forge(vec![
            route(&format!("GET {PROJECT}/issues/2"), closed(2)),
            route(
                &format!("GET {PROJECT}/issues/2/closed_by?per_page=100"),
                json!([merge_request(11, "closed")]),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests?source_branch=fournil/2&state=merged"),
                json!([]),
            ),
        ]);

        let status = forge.dependency(&ticket(2)).await.unwrap();

        assert_eq!(status, DependencyStatus::Closed);
    }

    #[tokio::test]
    async fn reports_a_dependency_closed_as_a_duplicate_as_not_planned() {
        let mut duplicate = closed(2);
        duplicate["duplicated_to_id"] = json!(991);
        let forge = forge(vec![route(&format!("GET {PROJECT}/issues/2"), duplicate)]);

        let status = forge.dependency(&ticket(2)).await.unwrap();

        assert_eq!(status, DependencyStatus::NotPlanned);
    }

    fn merge_request(iid: u64, state: &str) -> serde_json::Value {
        json!({
            "iid": iid, "title": "t", "state": state, "web_url": "u", "sha": "abc",
            "updated_at": "2026-12-01T10:00:00Z", "merged_at": null,
            "merge_commit_sha": null, "squash_commit_sha": null,
        })
    }

    #[tokio::test]
    async fn lists_the_comments_after_a_moment_without_system_notes() {
        let note = |id: u64, at: &str, system: bool| json!({"id": id, "body": format!("note {id}"), "author": user(7, "alice"), "created_at": at, "system": system});
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/issues/4/notes?sort=asc&order_by=created_at&per_page=100"),
                json!([
                    note(1, "2026-12-01T10:00:00Z", false),
                    note(2, "2026-12-01T12:00:00Z", true),
                    note(3, "2026-12-01T13:00:00Z", false),
                ]),
            ),
            member(7, Some(20)),
        ]);

        let comments = forge
            .comments(&ticket(4), Some("2026-12-01T11:00:00Z".parse().unwrap()))
            .await
            .unwrap();

        assert_eq!(
            comments,
            [Comment {
                id: 3,
                author: Account {
                    login: "alice".into(),
                    access: Access::Triage
                },
                body: "note 3".into(),
                created_at: "2026-12-01T13:00:00Z".parse().unwrap(),
            }]
        );
    }

    #[tokio::test]
    async fn opens_a_drafted_issue_in_its_milestone_without_a_state_label() {
        let draft = TicketDraft {
            repo: shop(),
            title: "Add a cart".into(),
            description: "Keep items.".into(),
            acceptance_criteria: vec!["an item stays".into()],
            milestone: "1.2.0".into(),
            depends_on: vec![],
        };
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/milestones?title=1.2.0"),
                json!([{"id": 31, "title": "1.2.0", "state": "active", "project_id": 1}]),
            ),
            route(&format!("POST {PROJECT}/issues"), issue(12, &[], "")).expecting(json!({
                "title": "Add a cart",
                "description": "Keep items.\n\n## Acceptance criteria\n\n- [ ] an item stays\n",
                "milestone_id": 31,
            })),
        ]);

        let created = forge.create(&draft).await.unwrap();

        assert_eq!(created, ticket(12));
    }

    #[tokio::test]
    async fn refuses_to_open_an_issue_in_a_missing_milestone() {
        let draft = TicketDraft {
            repo: shop(),
            title: "Add a cart".into(),
            description: String::new(),
            acceptance_criteria: vec!["x".into()],
            milestone: "9.9.9".into(),
            depends_on: vec![],
        };
        let forge = forge(vec![route(
            &format!("GET {PROJECT}/milestones?title=9.9.9"),
            json!([]),
        )]);

        let result = forge.create(&draft).await;

        assert!(matches!(result, Err(PortError::NotFound(m)) if m.contains("9.9.9")));
    }

    #[tokio::test]
    async fn refuses_a_repository_of_another_forge() {
        let forge = forge(vec![]);

        let result = forge
            .close(&TicketId {
                repo: RepoRef::new("github", "acme/shop"),
                issue: IssueNumber(1),
            })
            .await;

        assert!(
            matches!(result, Err(PortError::Other(e)) if e.to_string().contains("not on the forge `corp`"))
        );
    }
}
