use std::fmt::Write as _;

use domain::outcome::{ReviewComment, Verdict};
use domain::ports::PortResult;
use domain::ports::forge::{
    ChangeRequest, ChangeRequests, CiFailure, CiStatus, PullRequest, PullRequestDraft,
    PullRequestId, PullRequestState,
};
use domain::repo::RepoRef;
use domain::run::{CommitId, GitRemote, RunId};
use domain::ticket::TicketId;
use serde_json::json;
use tracing::{debug, info};

use crate::api::{GitlabError, encode};
use crate::ci;
use crate::model::{
    Bridge, Cancellation, Discussion, Job, MergeRequest, Note, Pipeline, Project, Reviewer,
};
use crate::transport::{Method, Transport};
use crate::{Accounts, GitlabForge};

/// Any non-blank user name goes with an access token over HTTPS; the token authenticates.
const GIT_USERNAME: &str = "oauth2";

/// How deep fournil follows a failing trigger job into its downstream pipelines.
const MAX_DOWNSTREAM_DEPTH: u32 = 3;

impl<T: Transport> GitlabForge<T> {
    pub(crate) async fn project_info(&self, repo: &RepoRef) -> PortResult<Project> {
        self.api.get(&self.project(repo)?, &[]).await
    }

    fn merge_request_path(&self, pull_request: &PullRequestId) -> PortResult<String> {
        Ok(format!(
            "{}/merge_requests/{}",
            self.project(&pull_request.repo)?,
            pull_request.number
        ))
    }

    /// The latest merge request from `branch` of the project itself: one from a fork that
    /// happens to name its branch the same is someone else's.
    async fn find_merge_request(
        &self,
        repo: &RepoRef,
        project: &Project,
        branch: &str,
        state: Option<&str>,
    ) -> PortResult<Option<MergeRequest>> {
        let mut query = vec![
            ("source_branch", branch),
            ("order_by", "created_at"),
            ("sort", "desc"),
        ];
        if let Some(state) = state {
            query.push(("state", state));
        }
        let found: Vec<MergeRequest> = self
            .api
            .get(&format!("{}/merge_requests", self.project(repo)?), &query)
            .await?;
        Ok(found
            .into_iter()
            .find(|mr| mr.source_project_id == Some(project.id)))
    }

    async fn pull_request_on(
        &self,
        repo: &RepoRef,
        branch: &str,
    ) -> PortResult<Option<PullRequest>> {
        let project = self.project_info(repo).await?;
        match self
            .find_merge_request(repo, &project, branch, None)
            .await?
        {
            Some(mr) => Ok(Some(self.view(repo, &project, mr.iid).await?)),
            None => Ok(None),
        }
    }

    async fn open_on(
        &self,
        repo: &RepoRef,
        branch: &str,
        draft: &PullRequestDraft,
    ) -> PortResult<PullRequest> {
        let info = self.project_info(repo).await?;
        let project = self.project(repo)?;
        let iid = if let Some(open) = self
            .find_merge_request(repo, &info, branch, Some("opened"))
            .await?
        {
            self.api
                .write(
                    Method::Put,
                    &format!("{project}/merge_requests/{}", open.iid),
                    json!({"title": draft.title, "description": draft.body}),
                )
                .await?;
            debug!(%repo, %branch, merge_request = open.iid, "updated the merge request");
            open.iid
        } else {
            let target = info
                .default_branch
                .clone()
                .ok_or_else(|| GitlabError::Unsupported(format!("{repo} has no default branch")))?;
            let created: MergeRequest = self
                .api
                .send(
                    Method::Post,
                    &format!("{project}/merge_requests"),
                    json!({
                        "source_branch": branch,
                        "target_branch": target,
                        "title": draft.title,
                        "description": draft.body,
                        "remove_source_branch": true,
                    }),
                )
                .await?;
            info!(%repo, %branch, merge_request = created.iid, "opened the merge request");
            created.iid
        };
        self.view(repo, &info, iid).await
    }

    /// One merge request as fournil sees it: its head, CI and pending change requests.
    async fn view(&self, repo: &RepoRef, project: &Project, iid: u64) -> PortResult<PullRequest> {
        let id = PullRequestId {
            repo: repo.clone(),
            number: iid,
        };
        let path = self.merge_request_path(&id)?;
        let mr: MergeRequest = self.api.get(&path, &[]).await?;
        let state = match mr.state.as_str() {
            "merged" => PullRequestState::Merged,
            "closed" => PullRequestState::Closed,
            _ => PullRequestState::Open,
        };
        let head = mr.sha.clone().unwrap_or_default();
        let ci = match head_pipeline(&mr) {
            Some(pipeline) => ci::status(pipeline),
            None => {
                self.ci_without_pipeline(repo, project, &head, mr.updated_at)
                    .await?
            }
        };
        let change_requests = if state == PullRequestState::Open {
            self.change_requests(repo, &path, &mr).await?
        } else {
            Vec::new()
        };
        Ok(PullRequest {
            id,
            url: mr.web_url,
            head: CommitId(head),
            state,
            ci,
            change_requests,
            auto_merge: mr.merge_when_pipeline_succeeds,
        })
    }

    /// A commit with no pipeline yet: pending when the repository defines a CI that will run
    /// one, none otherwise.
    pub(crate) async fn ci_without_pipeline(
        &self,
        repo: &RepoRef,
        project: &Project,
        sha: &str,
        since: jiff::Timestamp,
    ) -> PortResult<CiStatus> {
        let config = project
            .ci_config_path
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| ".gitlab-ci.yml".to_owned());
        let defined = if config.contains('@') || config.contains("://") {
            true
        } else {
            self.api
                .get_optional::<serde::de::IgnoredAny>(
                    &format!(
                        "{}/repository/files/{}",
                        self.project(repo)?,
                        encode(&config)
                    ),
                    &[("ref", sha)],
                )
                .await?
                .is_some()
        };
        debug!(%repo, %sha, defined, "no pipeline for the commit");
        Ok(if defined {
            CiStatus::Pending { since }
        } else {
            CiStatus::None
        })
    }

    async fn change_requests(
        &self,
        repo: &RepoRef,
        path: &str,
        mr: &MergeRequest,
    ) -> PortResult<Vec<ChangeRequest>> {
        let reviewers: Vec<Reviewer> = self.api.get(&format!("{path}/reviewers"), &[]).await?;
        let requesting: Vec<&Reviewer> = reviewers
            .iter()
            .filter(|r| r.state == "requested_changes")
            .collect();
        if requesting.is_empty() {
            return Ok(Vec::new());
        }
        let discussions: Vec<Discussion> = self
            .api
            .get_all(&format!("{path}/discussions"), &[])
            .await?;
        let notes: Vec<&Note> = discussions.iter().flat_map(|d| &d.notes).collect();
        let project = self.project(repo)?;
        let mut accounts = Accounts::new(self, &project);
        let mut requests = Vec::new();
        for reviewer in requesting {
            let theirs = || notes.iter().filter(|n| n.author.id == reviewer.user.id);
            let comments = theirs()
                .filter(|n| !n.system && n.resolvable && !n.resolved)
                .map(|n| ReviewComment {
                    path: n
                        .position
                        .as_ref()
                        .and_then(|p| p.new_path.clone().or_else(|| p.old_path.clone())),
                    line: n.position.as_ref().and_then(|p| p.new_line.or(p.old_line)),
                    body: n.body.clone(),
                })
                .collect();
            let submitted_at = theirs()
                .filter(|n| n.system && n.body.starts_with("requested changes"))
                .map(|n| n.created_at)
                .max()
                .or(reviewer.created_at)
                .unwrap_or(mr.updated_at);
            requests.push(ChangeRequest {
                author: accounts.get(&reviewer.user).await?,
                comments,
                submitted_at,
            });
        }
        Ok(requests)
    }

    /// The failing jobs of a pipeline, those of the downstream pipelines it triggered included.
    async fn failures(
        &self,
        pipeline: &Pipeline,
        project_id: u64,
        depth: u32,
    ) -> PortResult<Vec<CiFailure>> {
        let base = format!("projects/{}/pipelines/{}", project_id, pipeline.id);
        let jobs: Vec<Job> = self
            .api
            .get_all(&format!("{base}/jobs"), &[("scope[]", "failed")])
            .await?;
        let mut failures = Vec::new();
        for job in jobs
            .into_iter()
            .filter(|j| j.status == "failed" && !j.allow_failure)
        {
            let log = self
                .api
                .get_text(&format!("projects/{project_id}/jobs/{}/trace", job.id))
                .await?;
            failures.push(CiFailure {
                check: job.name,
                log: ci::log_tail(&log),
            });
        }
        if depth < MAX_DOWNSTREAM_DEPTH {
            let bridges: Vec<Bridge> = self
                .api
                .get_all(&format!("{base}/bridges"), &[("scope[]", "failed")])
                .await?;
            for bridge in bridges
                .into_iter()
                .filter(|b| b.status == "failed" && !b.allow_failure)
            {
                let Some(downstream) = bridge.downstream_pipeline else {
                    continue;
                };
                let downstream_project = downstream.project_id.unwrap_or(project_id);
                for failure in
                    Box::pin(self.failures(&downstream, downstream_project, depth + 1)).await?
                {
                    failures.push(CiFailure {
                        check: format!("{} / {}", bridge.name, failure.check),
                        log: failure.log,
                    });
                }
            }
        }
        Ok(failures)
    }
}

/// The merge request's pipeline, when it ran on the current head.
fn head_pipeline(mr: &MergeRequest) -> Option<&Pipeline> {
    mr.head_pipeline
        .as_ref()
        .filter(|p| mr.sha.as_deref() == Some(p.sha.as_str()))
}

/// Hidden in the rendered comment: the review run, so its verdict is posted once.
fn verdict_marker(run: &RunId) -> String {
    format!("<!-- fournil:verdict run={run} -->")
}

fn render_verdict(verdict: &Verdict, run: &RunId) -> String {
    let mut body = match verdict {
        Verdict::Approve => "**fournil review: approved.**\n".to_owned(),
        Verdict::RequestChanges { comments } => {
            let mut body = "**fournil review: changes requested.**\n\n".to_owned();
            for comment in comments {
                let place = match (&comment.path, comment.line) {
                    (Some(path), Some(line)) => format!("`{path}:{line}`: "),
                    (Some(path), None) => format!("`{path}`: "),
                    _ => String::new(),
                };
                let _ = writeln!(body, "- {place}{}", comment.body.trim());
            }
            body
        }
        Verdict::NeedsHuman { reason } => {
            format!(
                "**fournil review: a person must review this change.**\n\n{}\n",
                reason.trim()
            )
        }
    };
    body.push('\n');
    body.push_str(&verdict_marker(run));
    body
}

impl<T: Transport> ChangeRequests for GitlabForge<T> {
    fn remote(&self, repo: &RepoRef) -> impl Future<Output = PortResult<GitRemote>> + Send {
        std::future::ready(self.project(repo).map(|_| GitRemote {
            // Not the one GitLab gives, which could send the token to another host.
            url: format!("{}.git", repo.web_url()),
            username: GIT_USERNAME.to_owned(),
            token: self.token.clone(),
        }))
    }

    async fn pull_request(&self, ticket: &TicketId) -> PortResult<Option<PullRequest>> {
        self.pull_request_on(&ticket.repo, &ticket.branch()).await
    }

    async fn open_pull_request(
        &self,
        ticket: &TicketId,
        draft: &PullRequestDraft,
    ) -> PortResult<PullRequest> {
        self.open_on(&ticket.repo, &ticket.branch(), draft).await
    }

    async fn ci_failures(&self, pull_request: &PullRequestId) -> PortResult<Vec<CiFailure>> {
        let mr: MergeRequest = self
            .api
            .get(&self.merge_request_path(pull_request)?, &[])
            .await?;
        let Some(pipeline) = head_pipeline(&mr) else {
            return Ok(Vec::new());
        };
        let project_id = match pipeline.project_id {
            Some(id) => id,
            None => self.project_info(&pull_request.repo).await?.id,
        };
        let failures = self.failures(pipeline, project_id, 0).await?;
        debug!(repo = %pull_request.repo, merge_request = pull_request.number, count = failures.len(), "read the CI failures");
        Ok(failures)
    }

    async fn rerun_ci(&self, pull_request: &PullRequestId) -> PortResult<()> {
        let path = self.merge_request_path(pull_request)?;
        let mr: MergeRequest = self.api.get(&path, &[]).await?;
        if let Some(pipeline) = head_pipeline(&mr) {
            let project_id = match pipeline.project_id {
                Some(id) => id,
                None => self.project_info(&pull_request.repo).await?.id,
            };
            self.api
                .write(
                    Method::Post,
                    &format!("projects/{project_id}/pipelines/{}/retry", pipeline.id),
                    json!({}),
                )
                .await?;
        } else {
            self.api
                .write(Method::Post, &format!("{path}/pipelines"), json!({}))
                .await?;
        }
        info!(repo = %pull_request.repo, merge_request = pull_request.number, "reran the CI");
        Ok(())
    }

    async fn post_verdict(
        &self,
        pull_request: &PullRequestId,
        run: &RunId,
        verdict: &Verdict,
    ) -> PortResult<()> {
        let path = self.merge_request_path(pull_request)?;
        let marker = verdict_marker(run);
        let notes: Vec<Note> = self.api.get_all(&format!("{path}/notes"), &[]).await?;
        if notes.iter().any(|n| !n.system && n.body.contains(&marker)) {
            debug!(repo = %pull_request.repo, merge_request = pull_request.number, %run, "the verdict is already posted");
            return Ok(());
        }
        self.api
            .write(
                Method::Post,
                &format!("{path}/notes"),
                json!({"body": render_verdict(verdict, run)}),
            )
            .await?;
        info!(repo = %pull_request.repo, merge_request = pull_request.number, %run, "posted the verdict");
        Ok(())
    }

    async fn enable_auto_merge(
        &self,
        pull_request: &PullRequestId,
        head: &CommitId,
    ) -> PortResult<()> {
        let path = self.merge_request_path(pull_request)?;
        let mr: MergeRequest = self.api.get(&path, &[]).await?;
        if mr.state == "merged" {
            return Ok(());
        }
        let found = mr.sha.unwrap_or_default();
        if found != head.0 {
            return Err(GitlabError::HeadMoved {
                number: pull_request.number,
                expected: head.clone(),
                found: CommitId(found),
            }
            .into());
        }
        if mr.merge_when_pipeline_succeeds {
            debug!(repo = %pull_request.repo, merge_request = pull_request.number, "auto-merge is already on");
            return Ok(());
        }
        let project = self.project_info(&pull_request.repo).await?;
        if project.merge_trains_enabled == Some(true) {
            self.api
                .write(
                    Method::Post,
                    &format!(
                        "{}/merge_trains/merge_requests/{}",
                        self.project(&pull_request.repo)?,
                        pull_request.number
                    ),
                    json!({"sha": head, "auto_merge": true}),
                )
                .await?;
            info!(repo = %pull_request.repo, merge_request = pull_request.number, "queued the merge request on the merge train");
        } else {
            // `auto_merge` replaced `merge_when_pipeline_succeeds` in GitLab 17.11; older
            // instances read only the latter, and both mean the same to a newer one.
            self.api
                .write(
                    Method::Put,
                    &format!("{path}/merge"),
                    json!({
                        "sha": head,
                        "auto_merge": true,
                        "merge_when_pipeline_succeeds": true,
                        "should_remove_source_branch": true,
                    }),
                )
                .await?;
            info!(repo = %pull_request.repo, merge_request = pull_request.number, "enabled auto-merge");
        }
        Ok(())
    }

    async fn disable_auto_merge(&self, pull_request: &PullRequestId) -> PortResult<bool> {
        let path = self.merge_request_path(pull_request)?;
        let mr: MergeRequest = self.api.get(&path, &[]).await?;
        if mr.state != "opened" || !mr.merge_when_pipeline_succeeds {
            debug!(repo = %pull_request.repo, merge_request = pull_request.number, "auto-merge is not on");
            return Ok(false);
        }
        // `cancel_auto_merge` replaced it in GitLab 19.5, and older instances have only this
        // one. It takes the merge request off its merge train too, and answers a refusal with
        // a 201 whose body alone says so.
        let cancelled: Cancellation = self
            .api
            .send(
                Method::Post,
                &format!("{path}/cancel_merge_when_pipeline_succeeds"),
                json!({}),
            )
            .await?;
        if cancelled.status != "success" {
            return Err(GitlabError::AutoMergeKept {
                number: pull_request.number,
                message: cancelled.message.unwrap_or(cancelled.status),
            }
            .into());
        }
        info!(repo = %pull_request.repo, merge_request = pull_request.number, "turned auto-merge off");
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use domain::ports::PortError;
    use domain::ticket::{Access, Account};
    use serde_json::json;

    use super::*;
    use crate::api::tests::{Route, route};
    use crate::test_support::{PROJECT, forge, member, shop, ticket, user};

    fn project(extra: &serde_json::Value) -> Route {
        let mut body = json!({
            "id": 1,
            "path_with_namespace": "acme/shop",
            "description": null,
            "default_branch": "main",
            "only_allow_merge_if_pipeline_succeeds": true,
            "ci_config_path": "",
        });
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        route(&format!("GET {PROJECT}"), body)
    }

    fn merge_request(iid: u64, extra: &serde_json::Value) -> serde_json::Value {
        let mut body = json!({
            "iid": iid,
            "source_project_id": 1,
            "title": "Add a cart",
            "state": "opened",
            "web_url": format!("https://gitlab.corp.example/acme/shop/-/merge_requests/{iid}"),
            "sha": "head1",
            "labels": [],
            "updated_at": "2026-12-01T10:00:00Z",
            "merged_at": null,
            "merge_commit_sha": null,
            "squash_commit_sha": null,
            "merge_when_pipeline_succeeds": false,
            "head_pipeline": null,
        });
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        body
    }

    fn pipeline(id: u64, sha: &str, status: &str) -> serde_json::Value {
        json!({"id": id, "project_id": 1, "sha": sha, "status": status, "created_at": "2026-12-01T10:05:00Z"})
    }

    fn head() -> CommitId {
        CommitId("head1".into())
    }

    /// The merge request 9 of a project, with auto-merge on.
    fn armed() -> Route {
        route(
            &format!("GET {PROJECT}/merge_requests/9"),
            merge_request(9, &json!({"merge_when_pipeline_succeeds": true})),
        )
    }

    fn cancelling(answer: serde_json::Value) -> Route {
        route(
            &format!("POST {PROJECT}/merge_requests/9/cancel_merge_when_pipeline_succeeds"),
            answer,
        )
        .status(201)
    }

    fn pr(number: u64) -> PullRequestId {
        PullRequestId {
            repo: shop(),
            number,
        }
    }

    fn list(branch: &str, state: Option<&str>) -> String {
        let state = state.map_or(String::new(), |s| format!("&state={s}"));
        format!(
            "GET {PROJECT}/merge_requests?source_branch={branch}&order_by=created_at&sort=desc{state}"
        )
    }

    #[tokio::test]
    async fn reads_a_tickets_merge_request_with_its_green_pipeline() {
        let forge = forge(vec![
            project(&json!({})),
            route(
                &list("fournil/4", None),
                json!([merge_request(9, &json!({}))]),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(
                    9,
                    &json!({"head_pipeline": pipeline(70, "head1", "success")}),
                ),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/9/reviewers"),
                json!([]),
            ),
        ]);

        let pull_request = forge.pull_request(&ticket(4)).await.unwrap();

        assert_eq!(
            pull_request,
            Some(PullRequest {
                id: pr(9),
                url: "https://gitlab.corp.example/acme/shop/-/merge_requests/9".into(),
                head: CommitId("head1".into()),
                state: PullRequestState::Open,
                ci: CiStatus::Green,
                change_requests: vec![],
                auto_merge: false,
            })
        );
    }

    #[tokio::test]
    async fn ignores_a_merge_request_from_a_fork_on_the_same_branch_name() {
        let forge = forge(vec![
            project(&json!({})),
            route(
                &list("fournil/4", None),
                json!([merge_request(9, &json!({"source_project_id": 666}))]),
            ),
        ]);

        let pull_request = forge.pull_request(&ticket(4)).await.unwrap();

        assert_eq!(pull_request, None);
    }

    #[tokio::test]
    async fn reports_ci_pending_while_a_defined_pipeline_has_not_started_on_the_new_head() {
        let forge = forge(vec![
            project(&json!({})),
            route(
                &list("fournil/4", None),
                json!([merge_request(9, &json!({}))]),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(9, &json!({"head_pipeline": pipeline(70, "old", "failed")})),
            ),
            route(
                &format!("GET {PROJECT}/repository/files/.gitlab-ci.yml?ref=head1"),
                json!({"file_path": ".gitlab-ci.yml"}),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/9/reviewers"),
                json!([]),
            ),
        ]);

        let pull_request = forge.pull_request(&ticket(4)).await.unwrap().unwrap();

        assert_eq!(
            pull_request.ci,
            CiStatus::Pending {
                since: "2026-12-01T10:00:00Z".parse().unwrap()
            }
        );
    }

    #[tokio::test]
    async fn reports_no_ci_for_a_repository_without_a_ci_definition() {
        let forge = forge(vec![
            project(&json!({})),
            route(
                &list("fournil/4", None),
                json!([merge_request(9, &json!({}))]),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(9, &json!({})),
            ),
            route(
                &format!("GET {PROJECT}/repository/files/.gitlab-ci.yml?ref=head1"),
                json!({"message": "404 File Not Found"}),
            )
            .status(404),
            route(
                &format!("GET {PROJECT}/merge_requests/9/reviewers"),
                json!([]),
            ),
        ]);

        let pull_request = forge.pull_request(&ticket(4)).await.unwrap().unwrap();

        assert_eq!(pull_request.ci, CiStatus::None);
    }

    #[tokio::test]
    async fn collects_a_persons_change_request_with_their_unresolved_comments() {
        let note = |id: u64, body: &str, system: bool, resolved: bool, at: &str| {
            json!({
                "id": id, "body": body, "author": user(5, "carol"), "created_at": at,
                "system": system, "resolvable": !system, "resolved": resolved,
                "position": if system { json!(null) } else { json!({"new_path": "src/cart.rs", "new_line": 12, "old_path": "src/cart.rs", "old_line": null}) },
            })
        };
        let forge = forge(vec![
            project(&json!({})),
            route(
                &list("fournil/4", None),
                json!([merge_request(9, &json!({}))]),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(
                    9,
                    &json!({"head_pipeline": pipeline(70, "head1", "running")}),
                ),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/9/reviewers"),
                json!([
                    {"user": user(5, "carol"), "state": "requested_changes", "created_at": "2026-12-01T09:00:00Z"},
                    {"user": user(6, "dave"), "state": "approved", "created_at": "2026-12-01T09:00:00Z"},
                ]),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/9/discussions?per_page=100"),
                json!([
                    {"notes": [note(1, "Use a map.", false, false, "2026-12-01T11:00:00Z")]},
                    {"notes": [note(2, "Typo.", false, true, "2026-12-01T11:01:00Z")]},
                    {"notes": [note(3, "requested changes", true, false, "2026-12-01T11:02:00Z")]},
                ]),
            ),
            member(5, Some(30)),
        ]);

        let pull_request = forge.pull_request(&ticket(4)).await.unwrap().unwrap();

        assert_eq!(
            pull_request.change_requests,
            [ChangeRequest {
                author: Account {
                    login: "carol".into(),
                    access: Access::Write
                },
                comments: vec![ReviewComment {
                    path: Some("src/cart.rs".into()),
                    line: Some(12),
                    body: "Use a map.".into(),
                }],
                submitted_at: "2026-12-01T11:02:00Z".parse().unwrap(),
            }]
        );
    }

    #[tokio::test]
    async fn opens_a_merge_request_into_the_default_branch() {
        let draft = PullRequestDraft {
            title: "Add a cart".into(),
            body: "Closes #4".into(),
        };
        let forge = forge(vec![
            project(&json!({})),
            route(&list("fournil/4", Some("opened")), json!([])),
            route(
                &format!("POST {PROJECT}/merge_requests"),
                merge_request(9, &json!({})),
            )
            .expecting(json!({
                "source_branch": "fournil/4",
                "target_branch": "main",
                "title": "Add a cart",
                "description": "Closes #4",
                "remove_source_branch": true,
            })),
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(
                    9,
                    &json!({"head_pipeline": pipeline(70, "head1", "running")}),
                ),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/9/reviewers"),
                json!([]),
            ),
        ]);

        let pull_request = forge.open_pull_request(&ticket(4), &draft).await.unwrap();

        assert_eq!(pull_request.id, pr(9));
    }

    #[tokio::test]
    async fn updates_the_open_merge_request_instead_of_opening_another() {
        let draft = PullRequestDraft {
            title: "Add a cart".into(),
            body: "notes".into(),
        };
        let forge = forge(vec![
            project(&json!({})),
            route(
                &list("fournil/4", Some("opened")),
                json!([merge_request(10, &json!({}))]),
            ),
            route(
                &format!("PUT {PROJECT}/merge_requests/10"),
                merge_request(10, &json!({})),
            )
            .expecting(json!({"title": "Add a cart", "description": "notes"})),
            route(
                &format!("GET {PROJECT}/merge_requests/10"),
                merge_request(
                    10,
                    &json!({"head_pipeline": pipeline(70, "head1", "success")}),
                ),
            ),
            route(
                &format!("GET {PROJECT}/merge_requests/10/reviewers"),
                json!([]),
            ),
        ]);

        let pull_request = forge.open_pull_request(&ticket(4), &draft).await.unwrap();

        assert_eq!(pull_request.id, pr(10));
    }

    #[tokio::test]
    async fn returns_the_failing_jobs_logs_downstream_pipelines_included() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(
                    9,
                    &json!({"head_pipeline": pipeline(70, "head1", "failed")}),
                ),
            ),
            route(
                "GET projects/1/pipelines/70/jobs?scope[]=failed&per_page=100",
                json!([
                    {"id": 801, "name": "test", "status": "failed", "allow_failure": false},
                    {"id": 802, "name": "coverage", "status": "failed", "allow_failure": true},
                ]),
            ),
            route("GET projects/1/jobs/801/trace", json!(null)).text("FAILED test_cart\n"),
            route(
                "GET projects/1/pipelines/70/bridges?scope[]=failed&per_page=100",
                json!([{"name": "deploy", "status": "failed", "allow_failure": false, "downstream_pipeline": {"id": 90, "project_id": 2, "sha": "head1", "status": "failed", "created_at": "2026-12-01T10:06:00Z"}}]),
            ),
            route(
                "GET projects/2/pipelines/90/jobs?scope[]=failed&per_page=100",
                json!([{"id": 901, "name": "e2e", "status": "failed", "allow_failure": false}]),
            ),
            route("GET projects/2/jobs/901/trace", json!(null)).text("timeout\n"),
            route(
                "GET projects/2/pipelines/90/bridges?scope[]=failed&per_page=100",
                json!([]),
            ),
        ]);

        let failures = forge.ci_failures(&pr(9)).await.unwrap();

        assert_eq!(
            failures,
            [
                CiFailure {
                    check: "test".into(),
                    log: "FAILED test_cart".into()
                },
                CiFailure {
                    check: "deploy / e2e".into(),
                    log: "timeout".into()
                },
            ]
        );
    }

    #[tokio::test]
    async fn retries_the_pipeline_of_the_current_head() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(
                    9,
                    &json!({"head_pipeline": pipeline(70, "head1", "failed")}),
                ),
            ),
            route("POST projects/1/pipelines/70/retry", json!({})),
        ]);

        let result = forge.rerun_ci(&pr(9)).await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn starts_a_merge_request_pipeline_when_the_head_has_none() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(9, &json!({})),
            ),
            route(
                &format!("POST {PROJECT}/merge_requests/9/pipelines"),
                json!({}),
            ),
        ]);

        let result = forge.rerun_ci(&pr(9)).await;

        assert!(result.is_ok(), "{result:?}");
    }

    fn run(id: &str) -> RunId {
        RunId(id.into())
    }

    /// The notes of a merge request already carrying the verdict of the run `r1`.
    fn verdict_of_r1() -> Route {
        route(
            &format!("GET {PROJECT}/merge_requests/9/notes?per_page=100"),
            json!([{"id": 1, "body": "ok\n<!-- fournil:verdict run=r1 -->", "author": user(1, "fournil"), "created_at": "2026-12-01T10:00:00Z", "system": false}]),
        )
    }

    #[tokio::test]
    async fn posts_a_verdict_as_a_comment_marked_with_its_run() {
        let verdict = Verdict::RequestChanges {
            comments: vec![ReviewComment {
                path: Some("src/cart.rs".into()),
                line: Some(3),
                body: "Handle the empty cart.".into(),
            }],
        };
        let forge = forge(vec![
            route(&format!("GET {PROJECT}/merge_requests/9/notes?per_page=100"), json!([])),
            route(&format!("POST {PROJECT}/merge_requests/9/notes"), json!({})).expecting(json!({
                "body": "**fournil review: changes requested.**\n\n- `src/cart.rs:3`: Handle the empty cart.\n\n<!-- fournil:verdict run=r1 -->"
            })),
        ]);

        let result = forge.post_verdict(&pr(9), &run("r1"), &verdict).await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn does_not_repost_the_verdict_of_a_run() {
        let forge = forge(vec![verdict_of_r1()]);

        let result = forge
            .post_verdict(&pr(9), &run("r1"), &Verdict::Approve)
            .await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn posts_the_verdict_of_another_run() {
        let forge = forge(vec![
            verdict_of_r1(),
            route(&format!("POST {PROJECT}/merge_requests/9/notes"), json!({})).expecting(json!({
                "body": "**fournil review: approved.**\n\n<!-- fournil:verdict run=r2 -->"
            })),
        ]);

        let result = forge
            .post_verdict(&pr(9), &run("r2"), &Verdict::Approve)
            .await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn enables_merge_when_the_pipeline_succeeds() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(9, &json!({})),
            ),
            project(&json!({"merge_trains_enabled": false})),
            route(&format!("PUT {PROJECT}/merge_requests/9/merge"), json!({})).expecting(json!({
                "sha": "head1",
                "auto_merge": true,
                "merge_when_pipeline_succeeds": true,
                "should_remove_source_branch": true,
            })),
        ]);

        let result = forge.enable_auto_merge(&pr(9), &head()).await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn queues_on_the_merge_train_when_the_project_uses_one() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(9, &json!({})),
            ),
            project(&json!({"merge_trains_enabled": true})),
            route(
                &format!("POST {PROJECT}/merge_trains/merge_requests/9"),
                json!([]),
            )
            .expecting(json!({"sha": "head1", "auto_merge": true})),
        ]);

        let result = forge.enable_auto_merge(&pr(9), &head()).await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn leaves_auto_merge_alone_once_enabled() {
        let forge = forge(vec![armed()]);

        let result = forge.enable_auto_merge(&pr(9), &head()).await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn reports_a_merge_request_gitlab_refuses_to_merge() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(9, &json!({})),
            ),
            project(&json!({})),
            route(
                &format!("PUT {PROJECT}/merge_requests/9/merge"),
                json!({"message": "405 Method Not Allowed"}),
            )
            .status(405),
        ]);

        let result = forge.enable_auto_merge(&pr(9), &head()).await;

        assert!(matches!(result, Err(PortError::Other(e)) if e.to_string().contains("405")));
    }

    #[tokio::test]
    async fn refuses_to_enable_auto_merge_on_a_head_that_moved() {
        for already_on in [false, true] {
            let forge = forge(vec![route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(9, &json!({"merge_when_pipeline_succeeds": already_on})),
            )]);

            let result = forge
                .enable_auto_merge(&pr(9), &CommitId("approved".into()))
                .await;

            assert!(
                matches!(&result, Err(PortError::Other(e)) if e.to_string().contains("not at the approved")),
                "already on: {already_on}, {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn reports_a_head_gitlab_finds_moved() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(9, &json!({})),
            ),
            project(&json!({})),
            route(
                &format!("PUT {PROJECT}/merge_requests/9/merge"),
                json!({"message": "SHA does not match HEAD of source branch"}),
            )
            .status(409),
        ]);

        let result = forge.enable_auto_merge(&pr(9), &head()).await;

        assert!(
            matches!(&result, Err(PortError::Other(e)) if e.to_string().contains("does not match")),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn turns_auto_merge_off() {
        let forge = forge(vec![armed(), cancelling(json!({"status": "success"}))]);

        let turned_off = forge.disable_auto_merge(&pr(9)).await.unwrap();

        assert!(turned_off);
    }

    #[tokio::test]
    async fn reports_auto_merge_gitlab_keeps_on_behind_a_201() {
        let refusal = json!({
            "status": "error",
            "message": "Can't cancel the automatic merge",
            "http_status": 406,
        });
        let forge = forge(vec![armed(), cancelling(refusal)]);

        let result = forge.disable_auto_merge(&pr(9)).await;

        assert!(
            matches!(&result, Err(PortError::Other(e)) if e.to_string().contains("Can't cancel")),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn has_no_auto_merge_to_turn_off_when_none_is_on_or_the_merge_request_is_over() {
        let over_or_off = [
            json!({}),
            json!({"state": "merged", "merge_when_pipeline_succeeds": true}),
            json!({"state": "closed", "merge_when_pipeline_succeeds": true}),
        ];
        for extra in over_or_off {
            let forge = forge(vec![route(
                &format!("GET {PROJECT}/merge_requests/9"),
                merge_request(9, &extra),
            )]);

            let turned_off = forge.disable_auto_merge(&pr(9)).await.unwrap();

            assert!(!turned_off, "{extra}");
        }
    }

    #[tokio::test]
    async fn gives_git_the_https_remote_and_the_token() {
        let forge = forge(vec![]);

        let remote = forge.remote(&shop()).await.unwrap();

        assert_eq!(remote.url, "https://gitlab.corp.example/acme/shop.git");
        assert_eq!(remote.token.expose(), "glpat-test");
    }
}
