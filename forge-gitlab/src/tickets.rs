use domain::ports::forge::Tickets;
use domain::ports::{PortError, PortResult};
use domain::repo::{DependencyRef, RepoRef, parse_depends_on};
use domain::ticket::{
    Comment, DependencyStatus, Edit, Issue, IssueNumber, ProfileLabel, TicketDraft, TicketId,
    TicketState, profile_of_label,
};
use serde_json::json;
use tracing::{debug, info, warn};

use crate::model::{self, LabelEvent, LinkedIssue, MergeRequest, Note};
use crate::transport::{Method, Transport};
use crate::{Accounts, GitlabForge};

/// The only kind of GitLab issue link that orders work: the linked issue must land first.
const BLOCKED_BY: &str = "is_blocked_by";

/// The most notes read of an issue since its `ready`: anyone can have GitLab add some, and each
/// hundred costs a request at every pass.
const MAX_NOTES: usize = 1000;

impl<T: Transport> GitlabForge<T> {
    fn issue_path(&self, ticket: &TicketId) -> PortResult<String> {
        Ok(format!(
            "{}/issues/{}",
            self.project(&ticket.repo)?,
            ticket.issue
        ))
    }

    async fn tracked_issue(
        &self,
        repo: &RepoRef,
        project: &str,
        issue: model::Issue,
        accounts: &mut Accounts<'_, T>,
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
        let edited = match ready {
            Some(ready) if state != TicketState::NeedsHuman => {
                self.edited_since(&path, ready.created_at, accounts).await?
            }
            _ => None,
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
            edited,
            state_since: last_added(&events, &state.label()).map(|e| e.created_at),
            depends_on,
            unresolved_depends_on,
            profile_labels,
            labels: issue.labels,
        }))
    }

    /// GitLab dates no edit of an issue in its REST API, but notes each one on it. Read after the
    /// issue, so that no edit it already shows is missed.
    async fn edited_since(
        &self,
        path: &str,
        ready_at: jiff::Timestamp,
        accounts: &mut Accounts<'_, T>,
    ) -> PortResult<Option<Edit>> {
        // The most recent first: those before `ready` are not read.
        let mut notes: Vec<Note> = self
            .api
            .pages(
                &format!("{path}/notes"),
                &[
                    ("activity_filter", "only_activity"),
                    ("order_by", "created_at"),
                    ("sort", "desc"),
                ],
                |read: &[Note]| {
                    read.len() < MAX_NOTES && read.last().is_some_and(|n| n.created_at >= ready_at)
                },
            )
            .await?;
        notes.retain(|note| note.created_at >= ready_at);
        if notes.len() >= MAX_NOTES {
            warn!(
                path,
                max = MAX_NOTES,
                "too many notes since ready to tell the edits, taking the issue for edited"
            );
            return Ok(Some(Edit {
                by: None,
                at: ready_at,
            }));
        }
        let mut edits = Vec::new();
        for note in notes.iter().filter(|note| notes_an_edit(note)) {
            edits.push(Edit {
                by: Some(accounts.get(&note.author).await?),
                at: note.created_at,
            });
        }
        Ok(Edit::first_untrusted(edits, ready_at))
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
            match entry.resolve(repo) {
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

/// Whether GitLab wrote the note for a change of the title or the description. One that also
/// ticks a checkbox may be noted as the checkbox alone. Since GitLab 17.11, a new title is noted
/// in HTML, inside a `<div>` or a `<p>`.
fn notes_an_edit(note: &Note) -> bool {
    const EDITS: [&str; 4] = [
        "changed title",
        "changed the description",
        "marked the checklist item",
        "marked the task",
    ];
    let mut text = note.body.trim_start();
    while let Some((_, rest)) = text.strip_prefix('<').and_then(|t| t.split_once('>')) {
        text = rest.trim_start();
    }
    note.system && EDITS.iter().any(|edit| text.starts_with(edit))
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
                .tracked_issue(repo, &project, issue, &mut accounts)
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
                or_none(self.api.get_all(&format!("{path}/closed_by"), &[]).await)?;
            let merged = if closing.iter().any(|mr| mr.state == "merged") {
                true
            } else {
                let branch = target.branch();
                let own: Vec<MergeRequest> = or_none(
                    self.api
                        .get(
                            &format!("{}/merge_requests", self.project(&target.repo)?),
                            &[("source_branch", &branch), ("state", "merged")],
                        )
                        .await,
                )?;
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
        draft
            .validate()
            .map_err(|error| PortError::Other(Box::new(error)))?;
        let body = draft.body();
        let issue: model::Issue = self
            .api
            .send(
                Method::Post,
                &format!("{project}/issues"),
                json!({"title": draft.title, "description": body}),
            )
            .await?;
        let ticket = TicketId {
            repo: draft.repo.clone(),
            issue: IssueNumber(issue.iid),
        };
        info!(%ticket, "opened the issue");
        Ok(ticket)
    }
}

/// No merge request where GitLab knows no such list, as in a project that turned them off: the
/// issue itself was found.
fn or_none(listed: PortResult<Vec<MergeRequest>>) -> PortResult<Vec<MergeRequest>> {
    match listed {
        Err(PortError::NotFound(_)) => Ok(Vec::new()),
        listed => listed,
    }
}

#[cfg(test)]
mod tests {
    use domain::ticket::{Access, Account};
    use serde_json::json;

    use super::*;
    use crate::api::tests::{Route, route};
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
            "moved_to_id": null,
            "duplicated_to_id": null,
        })
    }

    fn activity(notes: serde_json::Value) -> Route {
        route(
            &format!(
                "GET {PROJECT}/issues/4/notes?activity_filter=only_activity&order_by=created_at&sort=desc&per_page=100"
            ),
            notes,
        )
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

    #[tokio::test]
    async fn reads_a_tracked_issue_with_who_made_it_ready() {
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
            activity(json!([])),
            member(9, Some(30)),
            member(7, None),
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
                state_since: Some("2026-12-01T10:00:00Z".parse().unwrap()),
                depends_on: vec![],
                unresolved_depends_on: vec![],
                edited: None,
                profile_labels: vec![],
                labels: vec!["bug".into(), "fournil::ready".into()],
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
            activity(json!([])),
            member(9, Some(40)),
            member(7, Some(40)),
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
        assert_eq!(issues[0].state_since, issues[0].ready_at);
    }

    /// Reads issue 4, set `ready` by bob on December 2nd, with one note of `username`'s on it.
    async fn edited_by_a_note(
        user_id: u64,
        username: &str,
        at: &str,
        system: bool,
        body: &str,
    ) -> Option<Edit> {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/issues?state=opened&per_page=100"),
                json!([issue(4, &["fournil::queued"], "")]),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/resource_label_events?per_page=100"),
                json!([label_event(
                    9,
                    "bob",
                    "fournil::ready",
                    "add",
                    "2026-12-02T10:00:00Z"
                )]),
            ),
            activity(json!([{
                "id": 1,
                "body": body,
                "author": user(user_id, username),
                "created_at": at,
                "system": system,
            }])),
            member(9, Some(30)),
            member(7, None),
            route(
                &format!("GET {PROJECT}/issues/4/links?per_page=100"),
                json!([]),
            ),
        ]);

        forge
            .tracked_issues(&shop())
            .await
            .unwrap()
            .remove(0)
            .edited
    }

    #[tokio::test]
    async fn reads_each_kind_of_edit_since_ready_by_someone_without_access() {
        for body in [
            "changed title from **{-A-}** to **{+B+}**",
            "<div>changed title from <code class=\"idiff\">A</code> to <code class=\"idiff\">B</code></div>",
            "<p>changed title from <code class=\"idiff\">A</code> to <code class=\"idiff\">B</code></p>",
            "changed the description",
            "marked the checklist item **Done** as completed",
        ] {
            let edited = edited_by_a_note(7, "alice", "2026-12-03T10:00:00Z", true, body).await;

            assert_eq!(
                edited,
                Some(Edit {
                    by: Some(Account {
                        login: "alice".into(),
                        access: Access::None
                    }),
                    at: "2026-12-03T10:00:00Z".parse().unwrap(),
                }),
                "{body}"
            );
        }
    }

    /// Issue 4, set `ready` on December 2nd, with these pages of `alice`'s notes on it.
    fn noted(pages: Vec<Route>) -> Vec<Route> {
        let mut routes = vec![
            route(
                &format!("GET {PROJECT}/issues?state=opened&per_page=100"),
                json!([issue(4, &["fournil::queued"], "")]),
            ),
            route(
                &format!("GET {PROJECT}/issues/4/resource_label_events?per_page=100"),
                json!([label_event(
                    9,
                    "bob",
                    "fournil::ready",
                    "add",
                    "2026-12-02T10:00:00Z"
                )]),
            ),
            member(9, Some(30)),
            member(7, None),
            route(
                &format!("GET {PROJECT}/issues/4/links?per_page=100"),
                json!([]),
            ),
        ];
        routes.extend(pages);
        routes
    }

    fn mentions(count: usize, at: &str) -> serde_json::Value {
        let note = json!({
            "id": 1,
            "body": "mentioned in issue #5",
            "author": user(7, "alice"),
            "created_at": at,
            "system": true,
        });
        json!(vec![note; count])
    }

    #[tokio::test]
    async fn reads_no_page_of_notes_from_before_ready() {
        let page = activity(mentions(100, "2026-12-01T10:00:00Z")).next_page("2");
        let forge = forge(noted(vec![page]));

        let issues = forge.tracked_issues(&shop()).await.unwrap();

        assert_eq!(issues[0].edited, None);
    }

    #[tokio::test]
    async fn takes_an_issue_flooded_with_notes_since_ready_for_edited() {
        let page = activity(mentions(MAX_NOTES, "2026-12-03T10:00:00Z")).next_page("2");
        let forge = forge(noted(vec![page]));

        let issues = forge.tracked_issues(&shop()).await.unwrap();

        assert!(issues[0].edited.is_some());
    }

    #[tokio::test]
    async fn takes_no_other_note_for_an_untrusted_edit() {
        let edit = "changed the description";
        for (case, id, name, at, system, body) in [
            (
                "a maintainer's",
                9,
                "bob",
                "2026-12-03T10:00:00Z",
                true,
                edit,
            ),
            (
                "before ready",
                7,
                "alice",
                "2026-12-01T10:00:00Z",
                true,
                edit,
            ),
            ("a comment", 7, "alice", "2026-12-03T10:00:00Z", false, edit),
            (
                "another note",
                7,
                "alice",
                "2026-12-03T10:00:00Z",
                true,
                "mentioned in issue #5",
            ),
        ] {
            let edited = edited_by_a_note(id, name, at, system, body).await;

            assert_eq!(edited, None, "{case}");
        }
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
                "gitlab.corp.example:acme/shop#2",
                "gitlab.corp.example:acme/billing#7",
                "gitlab.corp.example:platform/auth#3"
            ]
        );
        assert_eq!(
            issues[0].unresolved_depends_on,
            ["https://elsewhere.example/x/-/issues/1"]
        );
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
    async fn reports_a_closed_dependency_of_a_project_without_merge_requests_as_closed() {
        let missing = json!({"message": "404 Not found"});
        let forge = forge(vec![
            route(&format!("GET {PROJECT}/issues/2"), closed(2)),
            route(
                &format!("GET {PROJECT}/issues/2/closed_by?per_page=100"),
                missing.clone(),
            )
            .status(404),
            route(
                &format!("GET {PROJECT}/merge_requests?source_branch=fournil/2&state=merged"),
                missing,
            )
            .status(404),
        ]);

        let status = forge.dependency(&ticket(2)).await.unwrap();

        assert_eq!(status, DependencyStatus::Closed);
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
    async fn opens_a_drafted_issue_without_a_state_label() {
        let draft = TicketDraft {
            repo: shop(),
            title: "Add a cart".into(),
            description: "Keep items.".into(),
            acceptance_criteria: vec!["an item stays".into()],
            depends_on: vec![],
        };
        let forge = forge(vec![
            route(&format!("POST {PROJECT}/issues"), issue(12, &[], "")).expecting(json!({
                "title": "Add a cart",
                "description": "Keep items.\n\n## Acceptance criteria\n\n- [ ] an item stays\n\n_Opened through Fournil, for a member of its workspace._\n",
            })),
        ]);

        let created = forge.create(&draft).await.unwrap();

        assert_eq!(created, ticket(12));
    }

    #[tokio::test]
    async fn sends_no_issue_that_holds_a_quick_action() {
        let draft = TicketDraft {
            repo: shop(),
            title: "Add a cart".into(),
            description: "Keep items.\n/label ~\"fournil::ready\"".into(),
            acceptance_criteria: vec!["an item stays".into()],
            depends_on: vec![],
        };
        let forge = forge(vec![]);

        let result = forge.create(&draft).await;

        assert!(
            matches!(&result, Err(PortError::Other(e)) if e.to_string().contains("quick action")),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn refuses_a_repository_of_another_forge() {
        let forge = forge(vec![]);

        let result = forge
            .close(&TicketId {
                repo: RepoRef::new("github.com", "acme/shop"),
                issue: IssueNumber(1),
            })
            .await;

        assert!(
            matches!(result, Err(PortError::Other(e)) if e.to_string().contains("not on the forge `gitlab.corp.example`"))
        );
    }
}
