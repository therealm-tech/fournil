use std::collections::HashMap;
use std::sync::PoisonError;

use domain::ports::forge::Tickets;
use domain::ports::{PortError, PortResult};
use domain::repo::{DependencyRef, RepoRef, parse_depends_on};
use domain::ticket::{
    Access, Comment, DependencyStatus, Issue, IssueNumber, Milestone, ProfileLabel, TicketDraft,
    TicketId, TicketState,
};
use jiff::Timestamp;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;
use tracing::{debug, info};

use crate::api::{encode, is_unprocessable, other};
use crate::labels::{color, last_ready, profile_labels, resolve_state};
use crate::model::{self, Label, TimelineEvent};
use crate::{GithubError, GithubForge, Location};

/// An issue the native dependencies endpoint returns, which names its repository by API URL.
#[derive(Deserialize)]
struct LinkedIssue {
    number: u64,
    repository_url: String,
}

#[derive(Deserialize)]
struct Created {
    number: u64,
}

const CLOSER_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    issue(number: $number) {
      state
      stateReason
      timelineItems(itemTypes: [CLOSED_EVENT], last: 1) {
        nodes { ... on ClosedEvent { closer { __typename ... on PullRequest { merged } } } }
      }
    }
  }
}";

#[derive(Deserialize)]
struct CloserData {
    repository: Option<CloserRepository>,
}

#[derive(Deserialize)]
struct CloserRepository {
    issue: Option<CloserIssue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloserIssue {
    state: String,
    state_reason: Option<String>,
    timeline_items: CloserTimeline,
}

#[derive(Deserialize)]
struct CloserTimeline {
    nodes: Vec<ClosedEvent>,
}

#[derive(Deserialize)]
struct ClosedEvent {
    closer: Option<Closer>,
}

#[derive(Deserialize)]
struct Closer {
    #[serde(rename = "__typename")]
    kind: String,
    #[serde(default)]
    merged: Option<bool>,
}

impl GithubForge {
    async fn timeline(&self, at: &Location, issue: u64) -> PortResult<Vec<TimelineEvent>> {
        self.api
            .list(&at.owner, &format!("{}/issues/{issue}/timeline", at.base))
            .await
    }

    /// The `Depends-on:` entries of the body, then the issues GitHub records as blocking.
    async fn dependencies(
        &self,
        repo: &RepoRef,
        at: &Location,
        issue: &model::Issue,
    ) -> PortResult<(Vec<TicketId>, Vec<String>)> {
        let mut resolved = Vec::new();
        let mut unresolved = Vec::new();
        for entry in parse_depends_on(issue.body.as_deref().unwrap_or_default()) {
            match self.forges.resolve(&entry, repo) {
                Some(target) => resolved.push(target),
                None => {
                    if let DependencyRef::Url(url) = entry {
                        unresolved.push(url);
                    }
                }
            }
        }
        let path = format!(
            "{}/issues/{}/dependencies/blocked_by",
            at.base, issue.number
        );
        let linked: Vec<LinkedIssue> = match self.api.list(&at.owner, &path).await {
            Ok(linked) => linked,
            // GitHub Enterprise Server without issue dependencies.
            Err(PortError::NotFound(_)) => Vec::new(),
            Err(e) => return Err(e),
        };
        for link in linked {
            let Some((_, path)) = link.repository_url.split_once("/repos/") else {
                continue;
            };
            resolved.push(TicketId {
                repo: RepoRef {
                    forge: self.forge.clone(),
                    path: path.to_owned(),
                },
                issue: IssueNumber(link.number),
            });
        }
        resolved.sort();
        resolved.dedup();
        Ok((resolved, unresolved))
    }

    async fn issue(
        &self,
        repo: &RepoRef,
        at: &Location,
        issue: model::Issue,
        known: &mut HashMap<String, Access>,
    ) -> PortResult<Option<Issue>> {
        let timeline = self.timeline(at, issue.number).await?;
        let Some(state) = resolve_state(&issue.labels, &timeline) else {
            return Ok(None);
        };
        let author = self.account(at, &issue.user, known).await?;
        let (ready_by, ready_at) = match last_ready(&timeline) {
            Some((user, at_time)) => (Some(self.account(at, &user, known).await?), Some(at_time)),
            None => (None, None),
        };
        let mut profiles = Vec::new();
        for (name, applier) in profile_labels(&issue.labels, &timeline) {
            let applied_by = match applier {
                Some(user) => Some(self.account(at, &user, known).await?),
                None => None,
            };
            profiles.push(ProfileLabel { name, applied_by });
        }
        let (depends_on, unresolved_depends_on) = self.dependencies(repo, at, &issue).await?;
        Ok(Some(Issue {
            ticket: TicketId {
                repo: repo.clone(),
                issue: IssueNumber(issue.number),
            },
            title: issue.title,
            body: issue.body.unwrap_or_default(),
            author,
            state,
            ready_by,
            ready_at,
            milestone: issue.milestone.map(Into::into),
            depends_on,
            unresolved_depends_on,
            profile_labels: profiles,
        }))
    }

    /// Creates the `fournil::*` labels the repository lacks, once per process: GitHub would
    /// create them on first use anyway, but grey and undescribed.
    async fn ensure_labels(&self, repo: &RepoRef, at: &Location) -> PortResult<()> {
        let done = self
            .labelled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(repo);
        if done {
            return Ok(());
        }
        let existing: Vec<Label> = self
            .api
            .list(&at.owner, &format!("{}/labels", at.base))
            .await?;
        for state in TicketState::ALL {
            let name = state.label();
            if existing.iter().any(|l| l.name.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let body = json!({
                "name": name,
                "color": color(state),
                "description": format!("fournil: {state}"),
            });
            match self
                .api
                .send_empty(
                    &at.owner,
                    Method::POST,
                    &format!("{}/labels", at.base),
                    Some(&body),
                )
                .await
            {
                Ok(()) => info!(%repo, label = %name, "created a label"),
                // Created by someone else since the list: what was wanted.
                Err(e) if is_unprocessable(&e) => {}
                Err(e) => return Err(e),
            }
        }
        self.labelled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(repo.clone());
        Ok(())
    }

    fn comment_of(comment: model::Comment, author: domain::ticket::Account) -> Comment {
        Comment {
            id: comment.id,
            author,
            body: comment.body.unwrap_or_default(),
            created_at: comment.created_at,
        }
    }

    /// Whether the ticket's own pull request was merged, whatever closed the issue.
    async fn branch_merged(&self, at: &Location, target: &TicketId) -> PortResult<bool> {
        let head = encode(&format!("{}:{}", at.owner, target.branch()));
        let pulls: Vec<model::PullRequest> = self
            .api
            .list(
                &at.owner,
                &format!("{}/pulls?state=closed&head={head}", at.base),
            )
            .await?;
        Ok(pulls.iter().any(|p| p.merged_at.is_some()))
    }
}

impl Tickets for GithubForge {
    async fn tracked_issues(&self, repo: &RepoRef) -> PortResult<Vec<Issue>> {
        let at = self.locate(repo)?;
        let open: Vec<model::Issue> = self
            .api
            .list(&at.owner, &format!("{}/issues?state=open", at.base))
            .await?;
        let mut known = HashMap::new();
        let mut tracked = Vec::new();
        for issue in open {
            let labelled = issue
                .labels
                .iter()
                .any(|l| TicketState::from_label(&l.name).is_some());
            if issue.pull_request.is_some() || !labelled {
                continue;
            }
            if let Some(issue) = self.issue(repo, &at, issue, &mut known).await? {
                tracked.push(issue);
            }
        }
        debug!(%repo, tracked = tracked.len(), "listed the tracked issues");
        Ok(tracked)
    }

    async fn dependency(&self, target: &TicketId) -> PortResult<DependencyStatus> {
        let at = self.locate(&target.repo)?;
        let (owner, name) = target.repo.path.split_once('/').unwrap_or_default();
        let response = self
            .api
            .graphql::<CloserData>(
                &at.owner,
                CLOSER_QUERY,
                json!({ "owner": owner, "name": name, "number": target.issue.0 }),
            )
            .await?;
        if !response.errors.is_empty() {
            let messages: Vec<_> = response.errors.into_iter().map(|e| e.message).collect();
            return Err(other(GithubError::GraphQl(messages.join("; "))));
        }
        let issue = response
            .data
            .and_then(|d| d.repository?.issue)
            .ok_or_else(|| PortError::NotFound(target.to_string()))?;
        let status = if issue.state == "OPEN" {
            DependencyStatus::Open
        } else if issue.state_reason.as_deref() == Some("NOT_PLANNED") {
            DependencyStatus::NotPlanned
        } else {
            let closer = issue
                .timeline_items
                .nodes
                .into_iter()
                .last()
                .and_then(|e| e.closer);
            let merged = match closer {
                Some(c) if c.kind == "Commit" => true,
                Some(c) if c.merged == Some(true) => true,
                _ => self.branch_merged(&at, target).await?,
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
        let at = self.locate(&ticket.repo)?;
        self.ensure_labels(&ticket.repo, &at).await?;
        let issue: model::Issue = self
            .api
            .get(&at.owner, &format!("{}/issues/{}", at.base, ticket.issue))
            .await?;
        let target = state.label();
        let others: Vec<&str> = issue
            .labels
            .iter()
            .map(|l| l.name.as_str())
            .filter(|l| TicketState::from_label(l).is_some_and(|s| s != state))
            .collect();
        let has_target = issue.labels.iter().any(|l| l.name == target);
        // Added before the others go: an issue left with no `fournil::*` label in between
        // reads as cancelled.
        if !has_target {
            self.api
                .send_empty(
                    &at.owner,
                    Method::POST,
                    &format!("{}/issues/{}/labels", at.base, ticket.issue),
                    Some(&json!({ "labels": [target] })),
                )
                .await?;
        }
        for label in others {
            let path = format!(
                "{}/issues/{}/labels/{}",
                at.base,
                ticket.issue,
                encode(label)
            );
            match self
                .api
                .send_empty(&at.owner, Method::DELETE, &path, None)
                .await
            {
                Ok(()) | Err(PortError::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        info!(%ticket, %state, "set a ticket's state");
        Ok(())
    }

    async fn comment(&self, ticket: &TicketId, body: &str) -> PortResult<Comment> {
        let at = self.locate(&ticket.repo)?;
        let created: model::Comment = self
            .api
            .send(
                &at.owner,
                Method::POST,
                &format!("{}/issues/{}/comments", at.base, ticket.issue),
                &json!({ "body": body }),
            )
            .await?;
        let author = self
            .account(&at, &created.user, &mut HashMap::new())
            .await?;
        debug!(%ticket, comment = created.id, "commented on an issue");
        Ok(Self::comment_of(created, author))
    }

    async fn comments(
        &self,
        ticket: &TicketId,
        since: Option<Timestamp>,
    ) -> PortResult<Vec<Comment>> {
        let at = self.locate(&ticket.repo)?;
        let mut path = format!("{}/issues/{}/comments", at.base, ticket.issue);
        if let Some(since) = since {
            path = format!("{path}?since={}", encode(&since.to_string()));
        }
        let found: Vec<model::Comment> = self.api.list(&at.owner, &path).await?;
        let mut known = HashMap::new();
        let mut comments = Vec::new();
        // `since` filters on the last edit: an old comment edited later comes back too.
        for comment in found
            .into_iter()
            .filter(|c| since.is_none_or(|since| c.created_at > since))
        {
            let author = self.account(&at, &comment.user, &mut known).await?;
            comments.push(Self::comment_of(comment, author));
        }
        Ok(comments)
    }

    async fn close(&self, ticket: &TicketId) -> PortResult<()> {
        let at = self.locate(&ticket.repo)?;
        self.api
            .send_empty(
                &at.owner,
                Method::PATCH,
                &format!("{}/issues/{}", at.base, ticket.issue),
                Some(&json!({ "state": "closed" })),
            )
            .await?;
        info!(%ticket, "closed an issue");
        Ok(())
    }

    async fn create(&self, draft: &TicketDraft) -> PortResult<TicketId> {
        let at = self.locate(&draft.repo)?;
        draft.validate().map_err(other)?;
        let body = draft.body(&self.forges).map_err(other)?;
        let milestones: Vec<model::Milestone> = self
            .api
            .list(&at.owner, &format!("{}/milestones?state=open", at.base))
            .await?;
        let milestone = milestones
            .iter()
            .find(|m| m.title == draft.milestone)
            .ok_or_else(|| {
                PortError::NotFound(format!(
                    "the open milestone `{}` of {}",
                    draft.milestone, draft.repo
                ))
            })?;
        let created: Created = self
            .api
            .send(
                &at.owner,
                Method::POST,
                &format!("{}/issues", at.base),
                &json!({ "title": draft.title, "body": body, "milestone": milestone.number }),
            )
            .await?;
        let ticket = TicketId {
            repo: draft.repo.clone(),
            issue: IssueNumber(created.number),
        };
        info!(%ticket, "created an issue");
        Ok(ticket)
    }

    async fn milestones(&self, repo: &RepoRef) -> PortResult<Vec<Milestone>> {
        let at = self.locate(repo)?;
        let milestones: Vec<model::Milestone> = self
            .api
            .list(&at.owner, &format!("{}/milestones?state=all", at.base))
            .await?;
        Ok(milestones.into_iter().map(Into::into).collect())
    }
}

#[cfg(test)]
mod tests {
    use domain::ticket::Account;
    use serde_json::{Value, json};
    use wiremock::MockServer;

    use super::*;
    use crate::testing::{BASE, body, bot, forge, received, repo, respond, ticket, user};

    fn issue(number: u64, labels: &[&str], body: &str) -> Value {
        let labels: Vec<Value> = labels.iter().map(|l| json!({ "name": l })).collect();
        json!({
            "number": number,
            "title": format!("Issue {number}"),
            "body": body,
            "user": user("alice"),
            "labels": labels,
            "milestone": {
                "number": 3, "title": "1.2.0", "state": "open",
                "open_issues": 2, "closed_issues": 1,
            },
        })
    }

    fn labeled(name: &str, actor: &Value, at: &str) -> Value {
        json!({ "event": "labeled", "actor": actor, "created_at": at, "label": { "name": name } })
    }

    async fn permission(server: &MockServer, login: &str, role: &str) {
        respond(
            server,
            "GET",
            &format!("{BASE}/collaborators/{login}/permission"),
            200,
            json!({ "permission": "read", "role_name": role }),
        )
        .await;
    }

    async fn timeline(server: &MockServer, issue: u64, events: Value) {
        respond(
            server,
            "GET",
            &format!("{BASE}/issues/{issue}/timeline"),
            200,
            events,
        )
        .await;
    }

    async fn every_label_exists(server: &MockServer) {
        let labels: Vec<Value> = TicketState::ALL
            .iter()
            .map(|s| json!({ "name": s.label() }))
            .collect();
        respond(server, "GET", &format!("{BASE}/labels"), 200, json!(labels)).await;
    }

    fn at(rfc3339: &str) -> Timestamp {
        rfc3339.parse().unwrap()
    }

    #[tokio::test]
    async fn tracks_only_the_issues_carrying_a_fournil_label() {
        let (server, forge) = forge().await;
        let mut pull = issue(3, &["fournil::ci"], "");
        pull["pull_request"] = json!({});
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues"),
            200,
            json!([
                issue(1, &["fournil::queued"], ""),
                issue(2, &["bug"], ""),
                pull
            ]),
        )
        .await;
        timeline(&server, 1, json!([])).await;
        permission(&server, "alice", "write").await;

        let issues = forge.tracked_issues(&repo()).await.unwrap();

        assert_eq!(issues.len(), 1);
        let tracked = &issues[0];
        assert_eq!(tracked.ticket, ticket(1));
        assert_eq!(tracked.state, TicketState::Queued);
        assert_eq!(
            tracked.author,
            Account {
                login: "alice".into(),
                access: Access::Write
            }
        );
        assert_eq!(tracked.milestone.as_ref().map(|m| m.id), Some(3));
    }

    #[tokio::test]
    async fn reads_who_applied_ready_last_and_their_access() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues"),
            200,
            json!([issue(1, &["fournil::ready"], "")]),
        )
        .await;
        timeline(
            &server,
            1,
            json!([
                labeled("fournil::ready", &user("alice"), "2026-12-01T10:00:00Z"),
                labeled("fournil::ready", &user("bob"), "2026-12-02T10:00:00Z"),
            ]),
        )
        .await;
        permission(&server, "alice", "read").await;
        permission(&server, "bob", "triage").await;

        let issues = forge.tracked_issues(&repo()).await.unwrap();

        assert_eq!(
            issues[0].ready_by,
            Some(Account {
                login: "bob".into(),
                access: Access::Triage
            })
        );
        assert_eq!(issues[0].ready_at, Some(at("2026-12-02T10:00:00Z")));
    }

    #[tokio::test]
    async fn reads_each_profile_label_with_who_applied_it_and_their_access() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues"),
            200,
            json!([issue(1, &["fournil::queued", "fournil::profile::fast"], "")]),
        )
        .await;
        timeline(
            &server,
            1,
            json!([labeled(
                "fournil::profile::fast",
                &user("bob"),
                "2026-12-01T10:00:00Z"
            )]),
        )
        .await;
        permission(&server, "alice", "read").await;
        permission(&server, "bob", "triage").await;

        let issues = forge.tracked_issues(&repo()).await.unwrap();

        assert_eq!(
            issues[0].profile_labels,
            [ProfileLabel {
                name: "fast".into(),
                applied_by: Some(Account {
                    login: "bob".into(),
                    access: Access::Triage
                }),
            }]
        );
    }

    #[tokio::test]
    async fn a_bot_applying_ready_is_no_maintainer() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues"),
            200,
            json!([issue(1, &["fournil::ready"], "")]),
        )
        .await;
        timeline(
            &server,
            1,
            json!([labeled(
                "fournil::ready",
                &bot("helper[bot]"),
                "2026-12-01T10:00:00Z"
            )]),
        )
        .await;
        permission(&server, "alice", "read").await;

        let issues = forge.tracked_issues(&repo()).await.unwrap();

        assert_eq!(
            issues[0].ready_by,
            Some(Account {
                login: "helper[bot]".into(),
                access: Access::None
            })
        );
    }

    #[tokio::test]
    async fn resolves_several_fournil_labels_to_the_last_applied() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues"),
            200,
            json!([issue(1, &["fournil::needs-human", "fournil::ready"], "")]),
        )
        .await;
        timeline(
            &server,
            1,
            json!([
                labeled(
                    "fournil::needs-human",
                    &bot("fournil[bot]"),
                    "2026-12-01T10:00:00Z"
                ),
                labeled("fournil::ready", &user("alice"), "2026-12-02T10:00:00Z"),
            ]),
        )
        .await;
        permission(&server, "alice", "write").await;

        let issues = forge.tracked_issues(&repo()).await.unwrap();

        assert_eq!(issues[0].state, TicketState::Ready);
    }

    #[tokio::test]
    async fn merges_depends_on_lines_with_the_dependencies_github_records() {
        let (server, forge) = forge().await;
        let text = "Depends-on: #4, https://gitlab.corp.example/platform/auth/-/issues/3, https://elsewhere.example/x/issues/1";
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues"),
            200,
            json!([issue(1, &["fournil::queued"], text)]),
        )
        .await;
        timeline(&server, 1, json!([])).await;
        permission(&server, "alice", "write").await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues/1/dependencies/blocked_by"),
            200,
            json!([
                { "number": 9, "repository_url": format!("{}/repos/acme/billing", server.uri()) },
                { "number": 4, "repository_url": format!("{}/repos/acme/shop", server.uri()) },
            ]),
        )
        .await;

        let issues = forge.tracked_issues(&repo()).await.unwrap();

        let dependency = |forge: &str, path: &str, issue: u64| TicketId {
            repo: RepoRef::new(forge, path),
            issue: IssueNumber(issue),
        };
        assert_eq!(
            issues[0].depends_on,
            [
                dependency("corp", "platform/auth", 3),
                dependency("github", "acme/billing", 9),
                dependency("github", "acme/shop", 4),
            ]
        );
        assert_eq!(
            issues[0].unresolved_depends_on,
            ["https://elsewhere.example/x/issues/1"]
        );
    }

    #[tokio::test]
    async fn adds_the_new_state_before_removing_the_old_one() {
        let (server, forge) = forge().await;
        every_label_exists(&server).await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues/1"),
            200,
            issue(1, &["bug", "fournil::ci"], ""),
        )
        .await;
        respond(
            &server,
            "POST",
            &format!("{BASE}/issues/1/labels"),
            200,
            json!([]),
        )
        .await;
        let removed = format!("{BASE}/issues/1/labels/fournil%3A%3Aci");
        respond(&server, "DELETE", &removed, 200, json!([])).await;

        forge
            .set_state(&ticket(1), TicketState::Review)
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        let added = requests
            .iter()
            .position(|r| r.method.as_str() == "POST" && r.url.path().ends_with("/labels"))
            .unwrap();
        let dropped = requests
            .iter()
            .position(|r| r.method.as_str() == "DELETE")
            .unwrap();
        assert!(added < dropped);
        assert_eq!(
            body(&requests[added]),
            json!({ "labels": ["fournil::review"] })
        );
        assert_eq!(requests[dropped].url.path(), removed);
    }

    #[tokio::test]
    async fn setting_the_state_an_issue_already_has_writes_nothing() {
        let (server, forge) = forge().await;
        every_label_exists(&server).await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues/1"),
            200,
            issue(1, &["fournil::ci"], ""),
        )
        .await;

        forge.set_state(&ticket(1), TicketState::Ci).await.unwrap();

        let writes = server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.method.as_str() != "GET" && r.url.path().starts_with(BASE))
            .count();
        assert_eq!(writes, 0);
    }

    #[tokio::test]
    async fn creates_the_missing_labels_once_per_repository() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/labels"),
            200,
            json!([{ "name": "fournil::ready" }]),
        )
        .await;
        respond(&server, "POST", &format!("{BASE}/labels"), 201, json!({})).await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues/1"),
            200,
            issue(1, &["fournil::ready"], ""),
        )
        .await;

        for _ in 0..2 {
            forge
                .set_state(&ticket(1), TicketState::Ready)
                .await
                .unwrap();
        }

        let created = received(&server, "POST", &format!("{BASE}/labels")).await;
        assert_eq!(created.len(), TicketState::ALL.len() - 1);
        assert_eq!(
            received(&server, "GET", &format!("{BASE}/labels"))
                .await
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn lists_only_the_comments_created_after_since() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues/1/comments"),
            200,
            json!([
                { "id": 1, "user": user("alice"), "body": "edited", "created_at": "2026-12-01T00:00:00Z" },
                { "id": 2, "user": user("alice"), "body": "answer", "created_at": "2026-12-03T00:00:00Z" },
            ]),
        )
        .await;
        permission(&server, "alice", "admin").await;

        let comments = forge
            .comments(&ticket(1), Some(at("2026-12-02T00:00:00Z")))
            .await
            .unwrap();

        assert_eq!(
            comments,
            [Comment {
                id: 2,
                author: Account {
                    login: "alice".into(),
                    access: Access::Admin
                },
                body: "answer".into(),
                created_at: at("2026-12-03T00:00:00Z"),
            }]
        );
    }

    fn draft(milestone: &str) -> TicketDraft {
        TicketDraft {
            repo: repo(),
            title: "Add a cart".into(),
            description: "Users keep items.".into(),
            acceptance_criteria: vec!["an item stays in the cart".into()],
            milestone: milestone.into(),
            depends_on: vec![ticket(4)],
        }
    }

    async fn open_milestone(server: &MockServer) {
        respond(
            server,
            "GET",
            &format!("{BASE}/milestones"),
            200,
            json!([{ "number": 3, "title": "1.2.0", "state": "open" }]),
        )
        .await;
    }

    #[tokio::test]
    async fn creates_an_issue_in_its_milestone_without_a_fournil_label() {
        let (server, forge) = forge().await;
        open_milestone(&server).await;
        respond(
            &server,
            "POST",
            &format!("{BASE}/issues"),
            201,
            json!({ "number": 12 }),
        )
        .await;

        let created = forge.create(&draft("1.2.0")).await.unwrap();

        assert_eq!(created, ticket(12));
        let sent = body(&received(&server, "POST", &format!("{BASE}/issues")).await[0]);
        assert_eq!(sent["milestone"], 3);
        assert!(sent["body"].as_str().unwrap().contains("Depends-on: #4"));
        assert!(sent.get("labels").is_none());
    }

    #[tokio::test]
    async fn refuses_to_create_an_issue_in_a_milestone_that_does_not_exist() {
        let (server, forge) = forge().await;
        open_milestone(&server).await;

        let result = forge.create(&draft("9.9.9")).await;

        assert!(matches!(result, Err(PortError::NotFound(m)) if m.contains("9.9.9")));
    }

    async fn closed(server: &MockServer, state: &str, reason: Option<&str>, closer: Value) {
        respond(
            server,
            "POST",
            "/graphql",
            200,
            json!({ "data": { "repository": { "issue": {
                "state": state,
                "stateReason": reason,
                "timelineItems": { "nodes": [{ "closer": closer }] },
            } } } }),
        )
        .await;
    }

    #[tokio::test]
    async fn sorts_a_dependency_by_how_its_issue_was_closed() {
        let cases = [
            ("OPEN", None, Value::Null, DependencyStatus::Open),
            (
                "CLOSED",
                Some("NOT_PLANNED"),
                Value::Null,
                DependencyStatus::NotPlanned,
            ),
            (
                "CLOSED",
                Some("COMPLETED"),
                json!({ "__typename": "PullRequest", "merged": true }),
                DependencyStatus::Merged,
            ),
            (
                "CLOSED",
                Some("COMPLETED"),
                json!({ "__typename": "Commit" }),
                DependencyStatus::Merged,
            ),
            (
                "CLOSED",
                Some("COMPLETED"),
                Value::Null,
                DependencyStatus::Closed,
            ),
        ];

        for (state, reason, closer, expected) in cases {
            let (server, forge) = forge().await;
            closed(&server, state, reason, closer.clone()).await;
            respond(&server, "GET", &format!("{BASE}/pulls"), 200, json!([])).await;

            let status = forge.dependency(&ticket(4)).await.unwrap();

            assert_eq!(status, expected, "{state} {reason:?} {closer}");
        }
    }

    #[tokio::test]
    async fn a_dependency_closed_by_hand_after_its_pull_request_merged_is_merged() {
        let (server, forge) = forge().await;
        closed(&server, "CLOSED", Some("COMPLETED"), Value::Null).await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls"),
            200,
            json!([{
                "number": 20, "node_id": "PR_1", "html_url": "u", "state": "closed",
                "merged_at": "2026-12-01T00:00:00Z",
                "head": { "ref": "fournil/4", "sha": "abc" }, "base": { "ref": "main", "sha": "def" },
            }]),
        )
        .await;

        let status = forge.dependency(&ticket(4)).await.unwrap();

        assert_eq!(status, DependencyStatus::Merged);
        let asked = &received(&server, "GET", &format!("{BASE}/pulls")).await[0];
        assert!(
            asked
                .url
                .query()
                .unwrap()
                .contains("head=acme%3Afournil%2F4")
        );
    }
}
