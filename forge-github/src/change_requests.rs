use std::collections::HashMap;
use std::fmt::Write as _;

use domain::outcome::{ReviewComment, Verdict};
use domain::ports::PortResult;
use domain::ports::forge::{
    ChangeRequest, ChangeRequests, CiFailure, PullRequest, PullRequestDraft, PullRequestId,
    PullRequestState,
};
use domain::repo::RepoRef;
use domain::run::{CommitId, GitRemote, RunId};
use domain::ticket::TicketId;
use reqwest::Method;
use serde_json::json;
use tracing::{debug, info, warn};

use crate::api::{encode, other};
use crate::ci::{Signal, SignalState, log_tail};
use crate::model::{self, CheckRun, CommitStatus, Review, WorkflowRun};
use crate::{GithubError, GithubForge, Location};

/// Enough of a failing job's log for an agent to see why, without flooding its context.
const LOG_LINES: usize = 200;

pub(crate) const ENABLE_AUTO_MERGE: &str = "mutation($id: ID!, $method: PullRequestMergeMethod!, $head: GitObjectID!) {
  enablePullRequestAutoMerge(input: { pullRequestId: $id, mergeMethod: $method, expectedHeadOid: $head }) {
    clientMutationId
  }
}";

const DISABLE_AUTO_MERGE: &str = "mutation($id: ID!) {
  disablePullRequestAutoMerge(input: { pullRequestId: $id }) {
    clientMutationId
  }
}";

/// The GraphQL answer when every requirement is already met: auto-merge has nothing to wait
/// for, and GitHub wants the pull request merged directly.
const CLEAN_STATUS: &str = "clean status";

impl GithubForge {
    /// The pull request whose head is `branch`: the open one, or else the latest.
    pub(crate) async fn pull_request_on(
        &self,
        at: &Location,
        branch: &str,
    ) -> PortResult<Option<model::PullRequest>> {
        let head = encode(&format!("{}:{branch}", at.owner));
        let pulls: Vec<model::PullRequest> = self
            .api
            .list(
                &at.owner,
                &format!("{}/pulls?state=all&head={head}", at.base),
            )
            .await?;
        let open = pulls.iter().position(|p| p.state == "open");
        let latest = pulls
            .iter()
            .enumerate()
            .max_by_key(|(_, p)| p.number)
            .map(|(i, _)| i);
        Ok(open.or(latest).map(|i| pulls[i].clone()))
    }

    async fn find_on(&self, repo: &RepoRef, branch: &str) -> PortResult<Option<PullRequest>> {
        let at = self.locate(repo)?;
        match self.pull_request_on(&at, branch).await? {
            Some(pull) => self.build(repo, &at, pull).await.map(Some),
            None => Ok(None),
        }
    }

    pub(crate) async fn pull(&self, at: &Location, number: u64) -> PortResult<model::PullRequest> {
        self.api
            .get(&at.owner, &format!("{}/pulls/{number}", at.base))
            .await
    }

    pub(crate) async fn build(
        &self,
        repo: &RepoRef,
        at: &Location,
        pull: model::PullRequest,
    ) -> PortResult<PullRequest> {
        let state = match (pull.state.as_str(), pull.merged_at) {
            ("open", _) => PullRequestState::Open,
            (_, Some(_)) => PullRequestState::Merged,
            _ => PullRequestState::Closed,
        };
        let ci = self.ci(at, &pull.head.sha, &pull.base.name).await?;
        let change_requests = self.change_requests(at, pull.number).await?;
        Ok(PullRequest {
            id: PullRequestId {
                repo: repo.clone(),
                number: pull.number,
            },
            url: pull.html_url,
            head: CommitId(pull.head.sha),
            state,
            ci,
            change_requests,
            auto_merge: pull.auto_merge.is_some(),
        })
    }

    /// The change requests still standing: each reviewer's latest decisive review, when it
    /// requests changes. An approval or a dismissal withdraws an earlier one.
    async fn change_requests(&self, at: &Location, number: u64) -> PortResult<Vec<ChangeRequest>> {
        let reviews: Vec<Review> = self
            .api
            .list(&at.owner, &format!("{}/pulls/{number}/reviews", at.base))
            .await?;
        let mut latest: Vec<&Review> = Vec::new();
        for review in reviews.iter().filter(|r| {
            r.user.is_some()
                && matches!(
                    r.state.as_str(),
                    "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"
                )
        }) {
            let login = review.user.as_ref().map(|u| u.login.as_str());
            latest.retain(|r| r.user.as_ref().map(|u| u.login.as_str()) != login);
            latest.push(review);
        }
        let mut known = HashMap::new();
        let mut requests = Vec::new();
        for review in latest
            .into_iter()
            .filter(|r| r.state == "CHANGES_REQUESTED")
        {
            let (Some(user), Some(submitted_at)) = (&review.user, review.submitted_at) else {
                continue;
            };
            let author = self.account(at, user, &mut known).await?;
            let inline: Vec<model::ReviewComment> = self
                .api
                .list(
                    &at.owner,
                    &format!("{}/pulls/{number}/reviews/{}/comments", at.base, review.id),
                )
                .await?;
            let comments = review
                .body
                .iter()
                .filter(|b| !b.trim().is_empty())
                .map(|body| ReviewComment {
                    path: None,
                    line: None,
                    body: body.clone(),
                })
                .chain(inline.into_iter().map(|c| ReviewComment {
                    path: Some(c.path),
                    line: c.line,
                    body: c.body,
                }))
                .collect();
            requests.push(ChangeRequest {
                author,
                comments,
                submitted_at,
            });
        }
        Ok(requests)
    }

    pub(crate) async fn open_on(
        &self,
        repo: &RepoRef,
        branch: &str,
        draft: &PullRequestDraft,
    ) -> PortResult<PullRequest> {
        let at = self.locate(repo)?;
        let existing = self
            .pull_request_on(&at, branch)
            .await?
            .filter(|p| p.state == "open");
        let pull: model::PullRequest = if let Some(open) = existing {
            let updated = self
                .api
                .send(
                    &at.owner,
                    Method::PATCH,
                    &format!("{}/pulls/{}", at.base, open.number),
                    &json!({ "title": draft.title, "body": draft.body }),
                )
                .await?;
            info!(%repo, branch, number = open.number, "updated a pull request");
            updated
        } else {
            let repository: model::Repository = self.api.get(&at.owner, &at.base).await?;
            let created: model::PullRequest = self
                .api
                .send(
                    &at.owner,
                    Method::POST,
                    &format!("{}/pulls", at.base),
                    &json!({
                        "title": draft.title,
                        "body": draft.body,
                        "head": branch,
                        "base": repository.default_branch,
                    }),
                )
                .await?;
            info!(%repo, branch, number = created.number, "opened a pull request");
            created
        };
        self.build(repo, &at, pull).await
    }

    async fn failed_runs(&self, at: &Location, sha: &str) -> PortResult<Vec<CheckRun>> {
        let runs: Vec<CheckRun> = self
            .api
            .list_in(
                &at.owner,
                &format!("{}/commits/{sha}/check-runs", at.base),
                "check_runs",
            )
            .await?;
        Ok(runs
            .into_iter()
            .filter(|r| Signal::from(r).state == SignalState::Failed)
            .collect())
    }

    async fn failure_of(&self, at: &Location, run: CheckRun) -> CiFailure {
        let output = || {
            [&run.output.title, &run.output.summary, &run.output.text]
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let log = if run.is_actions() {
            // A check run of GitHub Actions is the job of the same id.
            let path = format!("{}/actions/jobs/{}/logs", at.base, run.id);
            match self.api.text(&at.owner, &path).await {
                Ok(log) => log_tail(&log, LOG_LINES),
                Err(error) => {
                    warn!(check = %run.name, %error, "cannot read a failing job's log");
                    output()
                }
            }
        } else {
            output()
        };
        CiFailure {
            check: run.name,
            log,
        }
    }

    fn verdict_body(verdict: &Verdict, run: &RunId) -> String {
        let body = match verdict {
            Verdict::Approve => "**fournil review: approved**\n".to_owned(),
            Verdict::RequestChanges { comments } => {
                let items = comments.iter().fold(String::new(), |mut out, comment| {
                    let place = match (&comment.path, comment.line) {
                        (Some(path), Some(line)) => format!("`{path}:{line}`: "),
                        (Some(path), None) => format!("`{path}`: "),
                        _ => String::new(),
                    };
                    // Writing to a String cannot fail.
                    let _ = writeln!(out, "- {place}{}", comment.body.trim());
                    out
                });
                format!("**fournil review: changes requested**\n\n{items}")
            }
            Verdict::NeedsHuman { reason } => {
                format!("**fournil review: needs a human**\n\n{}\n", reason.trim())
            }
        };
        format!("{body}\n{}\n", verdict_marker(run))
    }
}

/// Hidden in the rendered comment: the review run, so its verdict is posted once.
fn verdict_marker(run: &RunId) -> String {
    format!("<!-- fournil:verdict run={run} -->")
}

impl ChangeRequests for GithubForge {
    async fn remote(&self, repo: &RepoRef) -> PortResult<GitRemote> {
        let at = self.locate(repo)?;
        Ok(GitRemote {
            url: format!("{}/{}.git", self.web_url, repo.path),
            username: "x-access-token".to_owned(),
            token: self.api.token(&at.owner).await?,
        })
    }

    async fn pull_request(&self, ticket: &TicketId) -> PortResult<Option<PullRequest>> {
        self.find_on(&ticket.repo, &ticket.branch()).await
    }

    async fn open_pull_request(
        &self,
        ticket: &TicketId,
        draft: &PullRequestDraft,
    ) -> PortResult<PullRequest> {
        self.open_on(&ticket.repo, &ticket.branch(), draft).await
    }

    async fn ci_failures(&self, pull_request: &PullRequestId) -> PortResult<Vec<CiFailure>> {
        let at = self.locate(&pull_request.repo)?;
        let sha = self.pull(&at, pull_request.number).await?.head.sha;
        let mut failures = Vec::new();
        for run in self.failed_runs(&at, &sha).await? {
            failures.push(self.failure_of(&at, run).await);
        }
        let statuses: Vec<CommitStatus> = self
            .api
            .list_in(
                &at.owner,
                &format!("{}/commits/{sha}/status", at.base),
                "statuses",
            )
            .await?;
        failures.extend(
            statuses
                .into_iter()
                .filter(|s| Signal::from(s).state == SignalState::Failed)
                .map(|s| CiFailure {
                    check: s.context,
                    log: [s.description, s.target_url]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join("\n"),
                }),
        );
        debug!(
            pull_request = pull_request.number,
            failures = failures.len(),
            "read the CI failures"
        );
        Ok(failures)
    }

    async fn rerun_ci(&self, pull_request: &PullRequestId) -> PortResult<()> {
        let at = self.locate(&pull_request.repo)?;
        let sha = self.pull(&at, pull_request.number).await?.head.sha;
        let runs: Vec<WorkflowRun> = self
            .api
            .list_in(
                &at.owner,
                &format!("{}/actions/runs?head_sha={sha}", at.base),
                "workflow_runs",
            )
            .await?;
        let failed = runs.into_iter().filter(|r| {
            matches!(
                r.conclusion.as_deref(),
                Some("failure" | "cancelled" | "timed_out" | "startup_failure")
            )
        });
        for run in failed {
            self.api
                .send_empty(
                    &at.owner,
                    Method::POST,
                    &format!("{}/actions/runs/{}/rerun-failed-jobs", at.base, run.id),
                    None,
                )
                .await?;
            info!(
                pull_request = pull_request.number,
                run = run.id,
                "reran a workflow's failed jobs"
            );
        }
        Ok(())
    }

    async fn post_verdict(
        &self,
        pull_request: &PullRequestId,
        run: &RunId,
        verdict: &Verdict,
    ) -> PortResult<()> {
        let at = self.locate(&pull_request.repo)?;
        let path = format!("{}/issues/{}/comments", at.base, pull_request.number);
        let comments: Vec<model::Comment> = self.api.list(&at.owner, &path).await?;
        let marker = verdict_marker(run);
        if comments
            .iter()
            .any(|c| c.body.as_deref().is_some_and(|b| b.contains(&marker)))
        {
            debug!(
                pull_request = pull_request.number,
                %run, "the verdict is already posted"
            );
            return Ok(());
        }
        self.api
            .send_empty(
                &at.owner,
                Method::POST,
                &path,
                Some(&json!({ "body": Self::verdict_body(verdict, run) })),
            )
            .await?;
        info!(
            pull_request = pull_request.number,
            %run, "posted the reviewer's verdict"
        );
        Ok(())
    }

    async fn enable_auto_merge(
        &self,
        pull_request: &PullRequestId,
        head: &CommitId,
    ) -> PortResult<()> {
        let at = self.locate(&pull_request.repo)?;
        let pull = self.pull(&at, pull_request.number).await?;
        if pull.merged_at.is_some() {
            return Ok(());
        }
        if pull.head.sha != head.0 {
            return Err(other(GithubError::HeadMoved {
                number: pull.number,
                expected: head.clone(),
                found: CommitId(pull.head.sha),
            }));
        }
        if pull.auto_merge.is_some() {
            return Ok(());
        }
        let repository: model::Repository = self.api.get(&at.owner, &at.base).await?;
        let (graphql, rest) = merge_method(&repository);
        let response = self
            .api
            .graphql::<serde_json::Value>(
                &at.owner,
                ENABLE_AUTO_MERGE,
                json!({ "id": pull.node_id, "method": graphql, "head": head }),
            )
            .await?;
        let messages: Vec<String> = response.errors.into_iter().map(|e| e.message).collect();
        if messages.is_empty() {
            info!(
                pull_request = pull_request.number,
                method = rest,
                "enabled auto-merge"
            );
            return Ok(());
        }
        if !messages.iter().any(|m| m.contains(CLEAN_STATUS)) {
            return Err(other(GithubError::GraphQl(messages.join("; "))));
        }
        self.api
            .send_empty(
                &at.owner,
                Method::PUT,
                &format!("{}/pulls/{}/merge", at.base, pull.number),
                Some(&json!({ "merge_method": rest, "sha": head })),
            )
            .await?;
        info!(
            pull_request = pull_request.number,
            method = rest,
            "merged a pull request with nothing left to wait for"
        );
        Ok(())
    }

    async fn disable_auto_merge(&self, pull_request: &PullRequestId) -> PortResult<bool> {
        let at = self.locate(&pull_request.repo)?;
        let pull = self.pull(&at, pull_request.number).await?;
        if pull.state != "open" || pull.auto_merge.is_none() {
            debug!(pull_request = pull_request.number, "auto-merge is not on");
            return Ok(false);
        }
        let response = self
            .api
            .graphql::<serde_json::Value>(
                &at.owner,
                DISABLE_AUTO_MERGE,
                json!({ "id": pull.node_id }),
            )
            .await?;
        if !response.errors.is_empty() {
            let messages: Vec<String> = response.errors.into_iter().map(|e| e.message).collect();
            return Err(other(GithubError::GraphQl(messages.join("; "))));
        }
        info!(pull_request = pull_request.number, "turned auto-merge off");
        Ok(true)
    }
}

/// The merge method auto-merge uses: squash when the repository allows it, then rebase, then
/// a merge commit, GitHub refusing a method the repository disallows.
fn merge_method(repository: &model::Repository) -> (&'static str, &'static str) {
    if repository.allow_squash_merge != Some(false) {
        ("SQUASH", "squash")
    } else if repository.allow_rebase_merge != Some(false) {
        ("REBASE", "rebase")
    } else {
        ("MERGE", "merge")
    }
}

#[cfg(test)]
mod tests {
    use domain::ports::PortError;
    use domain::ticket::{Access, Account};
    use jiff::Timestamp;
    use serde_json::{Value, json};
    use wiremock::MockServer;

    use super::*;
    use crate::testing::{
        BASE, body, checks, forge, main_branch, received, repo, respond, ticket, user,
    };

    fn pull(number: u64, state: &str, merged: bool, auto_merge: bool) -> Value {
        json!({
            "number": number,
            "node_id": format!("PR_{number}"),
            "html_url": format!("https://github.com/acme/shop/pull/{number}"),
            "state": state,
            "merged_at": merged.then_some("2026-12-01T00:00:00Z"),
            "head": { "ref": "fournil/1", "sha": "head1" },
            "base": { "ref": "main", "sha": "base1" },
            "auto_merge": auto_merge.then(|| json!({ "merge_method": "squash" })),
            "title": "Add a cart",
            "labels": [],
        })
    }

    fn run() -> RunId {
        RunId("r1".into())
    }

    fn pr() -> PullRequestId {
        PullRequestId {
            repo: repo(),
            number: 20,
        }
    }

    fn head() -> CommitId {
        CommitId("head1".into())
    }

    async fn pull_request_20(server: &MockServer, pull: Value) {
        respond(server, "GET", &format!("{BASE}/pulls/20"), 200, pull).await;
    }

    async fn quiet_ci(server: &MockServer) {
        main_branch(server, "main1", &[]).await;
        checks(server, "head1", json!([]), json!([])).await;
    }

    async fn no_reviews(server: &MockServer, number: u64) {
        respond(
            server,
            "GET",
            &format!("{BASE}/pulls/{number}/reviews"),
            200,
            json!([]),
        )
        .await;
    }

    fn review(id: u64, login: &str, state: &str, body: &str) -> Value {
        json!({
            "id": id, "user": user(login), "state": state, "body": body,
            "submitted_at": format!("2026-12-0{id}T00:00:00Z"),
        })
    }

    #[tokio::test]
    async fn a_ticket_without_a_pull_request_has_none() {
        let (server, forge) = forge().await;
        respond(&server, "GET", &format!("{BASE}/pulls"), 200, json!([])).await;

        let found = forge.pull_request(&ticket(1)).await.unwrap();

        assert_eq!(found, None);
    }

    #[tokio::test]
    async fn reads_a_merged_pull_request_with_auto_merge_on() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls"),
            200,
            json!([pull(20, "closed", true, true)]),
        )
        .await;
        quiet_ci(&server).await;
        no_reviews(&server, 20).await;

        let found = forge.pull_request(&ticket(1)).await.unwrap().unwrap();

        assert_eq!(found.id, pr());
        assert_eq!(found.head, CommitId("head1".into()));
        assert_eq!(found.state, PullRequestState::Merged);
        assert_eq!(found.ci, domain::ports::forge::CiStatus::None);
        assert!(found.auto_merge);
    }

    #[tokio::test]
    async fn prefers_the_open_pull_request_of_the_branch() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls"),
            200,
            json!([
                pull(30, "closed", false, false),
                pull(20, "open", false, false)
            ]),
        )
        .await;
        quiet_ci(&server).await;
        no_reviews(&server, 20).await;

        let found = forge.pull_request(&ticket(1)).await.unwrap().unwrap();

        assert_eq!(found.id.number, 20);
        assert_eq!(found.state, PullRequestState::Open);
    }

    #[tokio::test]
    async fn keeps_only_the_change_requests_still_standing() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls"),
            200,
            json!([pull(20, "open", false, false)]),
        )
        .await;
        quiet_ci(&server).await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls/20/reviews"),
            200,
            json!([
                review(1, "alice", "CHANGES_REQUESTED", "Rename it."),
                review(2, "bob", "CHANGES_REQUESTED", "No."),
                review(3, "bob", "APPROVED", ""),
                review(4, "carol", "DISMISSED", ""),
                review(5, "alice", "COMMENTED", "Also this."),
            ]),
        )
        .await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls/20/reviews/1/comments"),
            200,
            json!([{ "path": "src/cart.rs", "line": 12, "body": "Not here." }]),
        )
        .await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/collaborators/alice/permission"),
            200,
            json!({ "permission": "write", "role_name": "write" }),
        )
        .await;

        let found = forge.pull_request(&ticket(1)).await.unwrap().unwrap();

        assert_eq!(
            found.change_requests,
            [ChangeRequest {
                author: Account {
                    login: "alice".into(),
                    access: Access::Write
                },
                comments: vec![
                    ReviewComment {
                        path: None,
                        line: None,
                        body: "Rename it.".into()
                    },
                    ReviewComment {
                        path: Some("src/cart.rs".into()),
                        line: Some(12),
                        body: "Not here.".into(),
                    },
                ],
                submitted_at: "2026-12-01T00:00:00Z".parse::<Timestamp>().unwrap(),
            }]
        );
    }

    #[tokio::test]
    async fn a_required_check_not_reported_yet_keeps_the_ci_pending() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls"),
            200,
            json!([pull(20, "open", false, false)]),
        )
        .await;
        main_branch(&server, "main1", &["test"]).await;
        checks(&server, "head1", json!([]), json!([])).await;
        no_reviews(&server, 20).await;

        let found = forge.pull_request(&ticket(1)).await.unwrap().unwrap();

        assert!(matches!(
            found.ci,
            domain::ports::forge::CiStatus::Pending { .. }
        ));
    }

    fn draft() -> PullRequestDraft {
        PullRequestDraft {
            title: "Add a cart".into(),
            body: "Closes #1".into(),
        }
    }

    #[tokio::test]
    async fn updates_the_open_pull_request_rather_than_opening_another() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls"),
            200,
            json!([pull(20, "open", false, false)]),
        )
        .await;
        respond(
            &server,
            "PATCH",
            &format!("{BASE}/pulls/20"),
            200,
            pull(20, "open", false, false),
        )
        .await;
        quiet_ci(&server).await;
        no_reviews(&server, 20).await;

        let opened = forge.open_pull_request(&ticket(1), &draft()).await.unwrap();

        assert_eq!(opened.id, pr());
        assert!(
            received(&server, "POST", &format!("{BASE}/pulls"))
                .await
                .is_empty()
        );
        let sent = body(&received(&server, "PATCH", &format!("{BASE}/pulls/20")).await[0]);
        assert_eq!(sent, json!({ "title": "Add a cart", "body": "Closes #1" }));
    }

    #[tokio::test]
    async fn opens_the_pull_request_of_the_ticket_branch_on_the_default_branch() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls"),
            200,
            json!([pull(10, "closed", false, false)]),
        )
        .await;
        respond(
            &server,
            "GET",
            BASE,
            200,
            json!({ "full_name": "acme/shop", "default_branch": "main" }),
        )
        .await;
        respond(
            &server,
            "POST",
            &format!("{BASE}/pulls"),
            201,
            pull(20, "open", false, false),
        )
        .await;
        quiet_ci(&server).await;
        no_reviews(&server, 20).await;

        let opened = forge.open_pull_request(&ticket(1), &draft()).await.unwrap();

        assert_eq!(opened.id, pr());
        let sent = body(&received(&server, "POST", &format!("{BASE}/pulls")).await[0]);
        assert_eq!(sent["head"], "fournil/1");
        assert_eq!(sent["base"], "main");
    }

    #[tokio::test]
    async fn reports_each_failing_check_with_the_end_of_its_log() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls/20"),
            200,
            pull(20, "open", false, false),
        )
        .await;
        let log = (1..=300)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let job = format!("{BASE}/actions/jobs/71/logs");
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(job.as_str()))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(log))
            .mount(&server)
            .await;
        checks(
            &server,
            "head1",
            json!([
                { "id": 71, "name": "test", "status": "completed", "conclusion": "failure",
                  "app": { "slug": "github-actions" } },
                { "id": 72, "name": "lint", "status": "completed", "conclusion": "success",
                  "app": { "slug": "github-actions" } },
                { "id": 73, "name": "external", "status": "completed", "conclusion": "failure",
                  "app": { "slug": "other" }, "output": { "title": "Broken", "summary": "3 errors" } },
            ]),
            json!([{ "context": "ci/legacy", "state": "error", "description": "crashed",
                     "target_url": "https://ci.example/1", "created_at": "2026-12-01T00:00:00Z" }]),
        )
        .await;

        let failures = forge.ci_failures(&pr()).await.unwrap();

        let checks: Vec<_> = failures.iter().map(|f| f.check.as_str()).collect();
        assert_eq!(checks, ["test", "external", "ci/legacy"]);
        assert!(failures[0].log.starts_with("line 101\n"));
        assert!(failures[0].log.ends_with("line 300"));
        assert_eq!(failures[1].log, "Broken\n\n3 errors");
        assert_eq!(failures[2].log, "crashed\nhttps://ci.example/1");
    }

    #[tokio::test]
    async fn reruns_only_the_failed_workflow_runs_of_the_head() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls/20"),
            200,
            pull(20, "open", false, false),
        )
        .await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/actions/runs"),
            200,
            json!({ "workflow_runs": [
                { "id": 1, "conclusion": "failure" },
                { "id": 2, "conclusion": "success" },
                { "id": 3, "conclusion": null },
            ] }),
        )
        .await;
        respond(
            &server,
            "POST",
            &format!("{BASE}/actions/runs/1/rerun-failed-jobs"),
            201,
            json!({}),
        )
        .await;

        forge.rerun_ci(&pr()).await.unwrap();

        let reruns: Vec<_> = server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.method.as_str() == "POST" && r.url.path().contains("/rerun"))
            .map(|r| r.url.path().to_owned())
            .collect();
        assert_eq!(reruns, [format!("{BASE}/actions/runs/1/rerun-failed-jobs")]);
        let listed = &received(&server, "GET", &format!("{BASE}/actions/runs")).await[0];
        assert!(listed.url.query().unwrap().contains("head_sha=head1"));
    }

    #[tokio::test]
    async fn posts_the_verdict_as_a_comment_marked_with_the_head() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls/20"),
            200,
            pull(20, "open", false, false),
        )
        .await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues/20/comments"),
            200,
            json!([]),
        )
        .await;
        respond(
            &server,
            "POST",
            &format!("{BASE}/issues/20/comments"),
            201,
            json!({}),
        )
        .await;
        let verdict = Verdict::RequestChanges {
            comments: vec![ReviewComment {
                path: Some("src/cart.rs".into()),
                line: Some(3),
                body: "Handle the empty cart.".into(),
            }],
        };

        forge.post_verdict(&pr(), &run(), &verdict).await.unwrap();

        let sent = body(&received(&server, "POST", &format!("{BASE}/issues/20/comments")).await[0]);
        assert_eq!(
            sent["body"],
            "**fournil review: changes requested**\n\n- `src/cart.rs:3`: Handle the empty cart.\n\n<!-- fournil:verdict run=r1 -->\n"
        );
        assert!(
            received(&server, "POST", &format!("{BASE}/pulls/20/reviews"))
                .await
                .is_empty()
        );
    }

    /// A pull request already carrying the verdict of the run `r1`.
    async fn verdict_of_r1_posted() -> (MockServer, GithubForge) {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/issues/20/comments"),
            200,
            json!([{ "id": 1, "user": user("fournil[bot]"), "created_at": "2026-12-01T00:00:00Z",
                     "body": "**fournil review: approved**\n\n<!-- fournil:verdict run=r1 -->\n" }]),
        )
        .await;
        respond(
            &server,
            "POST",
            &format!("{BASE}/issues/20/comments"),
            201,
            json!({}),
        )
        .await;
        (server, forge)
    }

    #[tokio::test]
    async fn does_not_repost_the_verdict_of_a_run() {
        let (server, forge) = verdict_of_r1_posted().await;

        forge
            .post_verdict(&pr(), &run(), &Verdict::Approve)
            .await
            .unwrap();

        assert!(
            received(&server, "POST", &format!("{BASE}/issues/20/comments"))
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn posts_the_verdict_of_another_run() {
        let (server, forge) = verdict_of_r1_posted().await;

        forge
            .post_verdict(&pr(), &RunId("r2".into()), &Verdict::Approve)
            .await
            .unwrap();

        let sent = received(&server, "POST", &format!("{BASE}/issues/20/comments")).await;
        assert_eq!(
            body(&sent[0])["body"],
            "**fournil review: approved**\n\n<!-- fournil:verdict run=r2 -->\n"
        );
    }

    async fn squash_only(server: &MockServer) {
        respond(
            server,
            "GET",
            BASE,
            200,
            json!({ "full_name": "acme/shop", "default_branch": "main",
                    "allow_squash_merge": true, "allow_rebase_merge": false }),
        )
        .await;
    }

    #[tokio::test]
    async fn enables_native_auto_merge_on_the_approved_head_with_the_method_the_repository_allows()
    {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls/20"),
            200,
            pull(20, "open", false, false),
        )
        .await;
        squash_only(&server).await;
        respond(&server, "POST", "/graphql", 200, json!({ "data": {} })).await;

        forge.enable_auto_merge(&pr(), &head()).await.unwrap();

        let sent = body(&received(&server, "POST", "/graphql").await[0]);
        assert_eq!(
            sent["variables"],
            json!({ "id": "PR_20", "method": "SQUASH", "head": "head1" })
        );
        assert!(
            received(&server, "PUT", &format!("{BASE}/pulls/20/merge"))
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn merges_a_pull_request_auto_merge_would_have_nothing_to_wait_for() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls/20"),
            200,
            pull(20, "open", false, false),
        )
        .await;
        squash_only(&server).await;
        respond(
            &server,
            "POST",
            "/graphql",
            200,
            json!({ "data": null, "errors": [{ "message": "Pull request Pull request is in clean status" }] }),
        )
        .await;
        respond(
            &server,
            "PUT",
            &format!("{BASE}/pulls/20/merge"),
            200,
            json!({ "merged": true }),
        )
        .await;

        forge.enable_auto_merge(&pr(), &head()).await.unwrap();

        let sent = body(&received(&server, "PUT", &format!("{BASE}/pulls/20/merge")).await[0]);
        assert_eq!(sent, json!({ "merge_method": "squash", "sha": "head1" }));
    }

    #[tokio::test]
    async fn reports_any_other_refusal_to_enable_auto_merge() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls/20"),
            200,
            pull(20, "open", false, false),
        )
        .await;
        squash_only(&server).await;
        respond(
            &server,
            "POST",
            "/graphql",
            200,
            json!({ "data": null, "errors": [{ "message": "Auto merge is not allowed for this repository" }] }),
        )
        .await;

        let result = forge.enable_auto_merge(&pr(), &head()).await;

        assert!(
            matches!(result, Err(PortError::Other(e)) if e.to_string().contains("not allowed"))
        );
    }

    #[tokio::test]
    async fn leaves_auto_merge_already_on_as_it_is() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls/20"),
            200,
            pull(20, "open", false, true),
        )
        .await;

        forge.enable_auto_merge(&pr(), &head()).await.unwrap();

        assert!(received(&server, "POST", "/graphql").await.is_empty());
    }

    #[tokio::test]
    async fn refuses_to_enable_auto_merge_on_a_head_that_moved() {
        for already_on in [false, true] {
            let (server, forge) = forge().await;
            pull_request_20(&server, pull(20, "open", false, already_on)).await;

            let result = forge
                .enable_auto_merge(&pr(), &CommitId("approved".into()))
                .await;

            assert!(
                matches!(&result, Err(PortError::Other(e)) if e.to_string().contains("not at the approved")),
                "already on: {already_on}, {result:?}"
            );
            assert!(received(&server, "POST", "/graphql").await.is_empty());
        }
    }

    #[tokio::test]
    async fn reports_a_head_github_finds_moved() {
        let (server, forge) = forge().await;
        pull_request_20(&server, pull(20, "open", false, false)).await;
        squash_only(&server).await;
        respond(
            &server,
            "POST",
            "/graphql",
            200,
            json!({ "data": null, "errors": [{ "message": "Head sha didn't match expected OID" }] }),
        )
        .await;

        let result = forge.enable_auto_merge(&pr(), &head()).await;

        assert!(
            matches!(&result, Err(PortError::Other(e)) if e.to_string().contains("expected OID")),
            "{result:?}"
        );
        assert!(
            received(&server, "PUT", &format!("{BASE}/pulls/20/merge"))
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn turns_auto_merge_off() {
        let (server, forge) = forge().await;
        pull_request_20(&server, pull(20, "open", false, true)).await;
        respond(&server, "POST", "/graphql", 200, json!({ "data": {} })).await;

        let turned_off = forge.disable_auto_merge(&pr()).await.unwrap();

        let sent = body(&received(&server, "POST", "/graphql").await[0]);
        assert!(turned_off);
        assert!(
            sent["query"]
                .as_str()
                .unwrap()
                .contains("disablePullRequestAutoMerge"),
            "{sent}"
        );
        assert_eq!(sent["variables"], json!({ "id": "PR_20" }));
    }

    #[tokio::test]
    async fn has_no_auto_merge_to_turn_off_when_none_is_on_or_the_pull_request_is_over() {
        let over_or_off = [
            pull(20, "open", false, false),
            pull(20, "closed", true, true),
            pull(20, "closed", false, true),
        ];
        for pull in over_or_off {
            let (server, forge) = forge().await;
            pull_request_20(&server, pull.clone()).await;

            let turned_off = forge.disable_auto_merge(&pr()).await.unwrap();

            assert!(!turned_off, "{pull}");
            assert!(
                received(&server, "POST", "/graphql").await.is_empty(),
                "{pull}"
            );
        }
    }

    #[tokio::test]
    async fn reports_auto_merge_github_keeps_on() {
        let (server, forge) = forge().await;
        pull_request_20(&server, pull(20, "open", false, true)).await;
        respond(
            &server,
            "POST",
            "/graphql",
            200,
            json!({ "data": null, "errors": [{ "message": "Resource not accessible by integration" }] }),
        )
        .await;

        let result = forge.disable_auto_merge(&pr()).await;

        assert!(
            matches!(&result, Err(PortError::Other(e)) if e.to_string().contains("not accessible")),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn pushes_over_https_with_an_installation_token() {
        let (_server, forge) = forge().await;

        let remote = forge.remote(&repo()).await.unwrap();

        assert_eq!(remote.url, "https://github.com/acme/shop.git");
        assert_eq!(remote.username, "x-access-token");
        assert_eq!(remote.token.expose(), "ghs_test");
    }
}
