use std::collections::HashSet;

use domain::ports::forge::{
    CiStatus, MergedPullRequest, PublishedRelease, PullRequestId, ReleaseDraft, Releases,
};
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::CommitId;
use serde_json::json;
use tracing::{debug, info};

use crate::GitlabForge;
use crate::api::{GitlabError, encode};
use crate::ci;
use crate::model::{Commit, Compare, MergeRequest, Pipeline, Release, Tag};
use crate::transport::{Method, Transport};

/// A child pipeline's status already counts in its parent's.
const CHILD_PIPELINE: &str = "parent_pipeline";

/// Where the pipelines of merge requests run, beside the branch pipelines.
const MERGE_REQUEST_REFS: &str = "refs/merge-requests/";

/// The order of a commit's pipelines, newest first.
const NEWEST_FIRST: [(&str, &str); 2] = [("order_by", "id"), ("sort", "desc")];

/// The commit a merged merge request left on its target branch.
fn landed(mr: &MergeRequest) -> Option<&str> {
    mr.merge_commit_sha
        .as_deref()
        .or(mr.squash_commit_sha.as_deref())
        .or(mr.sha.as_deref())
}

impl<T: Transport> Releases for GitlabForge<T> {
    async fn commit_ci(&self, repo: &RepoRef, commit: &CommitId) -> PortResult<CiStatus> {
        let project = self.project(repo)?;
        let path = format!("{project}/pipelines");
        let sha = ("sha", commit.0.as_str());
        let pipelines: Vec<Pipeline> = self
            .api
            .get(&path, &[sha, NEWEST_FIRST[0], NEWEST_FIRST[1]])
            .await?;
        let on_branches: Vec<Pipeline> = self
            .api
            .get(
                &path,
                &[sha, ("scope", "branches"), NEWEST_FIRST[0], NEWEST_FIRST[1]],
            )
            .await?;
        // A tag on the commit runs a pipeline of its own, which says nothing of the branch.
        if let Some(pipeline) = pipelines.iter().find(|p| {
            p.source.as_deref() != Some(CHILD_PIPELINE)
                && (on_branches.iter().any(|b| b.id == p.id)
                    || p.git_ref
                        .as_deref()
                        .is_some_and(|r| r.starts_with(MERGE_REQUEST_REFS)))
        }) {
            return Ok(ci::status(pipeline));
        }
        let info = self.project_info(repo).await?;
        let detail: Commit = self
            .api
            .get(&format!("{project}/repository/commits/{}", commit.0), &[])
            .await?;
        let since = detail.committed_date.unwrap_or_else(jiff::Timestamp::now);
        self.ci_without_pipeline(repo, &info, &commit.0, since)
            .await
    }

    async fn close_milestone(&self, repo: &RepoRef, milestone: u64) -> PortResult<()> {
        self.api
            .write(
                Method::Put,
                &format!("{}/milestones/{milestone}", self.project(repo)?),
                json!({"state_event": "close"}),
            )
            .await?;
        info!(%repo, milestone, "closed the milestone");
        Ok(())
    }

    async fn tag(&self, repo: &RepoRef, name: &str) -> PortResult<Option<CommitId>> {
        let tag: Option<Tag> = self
            .api
            .get_optional(
                &format!("{}/repository/tags/{}", self.project(repo)?, encode(name)),
                &[],
            )
            .await?;
        Ok(tag.map(|t| CommitId(t.commit.id)))
    }

    async fn merged_pull_requests(
        &self,
        repo: &RepoRef,
        since_tag: Option<String>,
    ) -> PortResult<Vec<MergedPullRequest>> {
        let project = self.project(repo)?;
        let info = self.project_info(repo).await?;
        let default_branch = info
            .default_branch
            .ok_or_else(|| GitlabError::Unsupported(format!("{repo} has no default branch")))?;
        let mut query = vec![
            ("state", "merged".to_owned()),
            ("target_branch", default_branch.clone()),
            ("order_by", "updated_at".to_owned()),
            ("sort", "asc".to_owned()),
        ];
        let mut since_commits: Option<HashSet<String>> = None;
        if let Some(tag) = &since_tag {
            let found: Tag = self
                .api
                .get(&format!("{project}/repository/tags/{}", encode(tag)), &[])
                .await?;
            if let Some(date) = found.commit.committed_date {
                query.push(("updated_after", date.to_string()));
            }
            let compare: Compare = self
                .api
                .get(
                    &format!("{project}/repository/compare"),
                    &[("from", tag), ("to", &default_branch)],
                )
                .await?;
            since_commits = Some(compare.commits.into_iter().map(|c| c.id).collect());
        }
        let pairs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let mut merged: Vec<MergeRequest> = self
            .api
            .get_all(&format!("{project}/merge_requests"), &pairs)
            .await?;
        if let Some(commits) = &since_commits {
            merged.retain(|mr| landed(mr).is_some_and(|sha| commits.contains(sha)));
        }
        merged.sort_by_key(|mr| mr.merged_at);
        debug!(%repo, ?since_tag, count = merged.len(), "listed the merged merge requests");
        Ok(merged
            .into_iter()
            .map(|mr| MergedPullRequest {
                number: mr.iid,
                title: mr.title,
                labels: mr.labels,
                url: mr.web_url,
            })
            .collect())
    }

    async fn merge_commit(&self, pull_request: &PullRequestId) -> PortResult<Option<CommitId>> {
        let mr: MergeRequest = self
            .api
            .get(
                &format!(
                    "{}/merge_requests/{}",
                    self.project(&pull_request.repo)?,
                    pull_request.number
                ),
                &[],
            )
            .await?;
        if mr.state != "merged" {
            return Ok(None);
        }
        Ok(landed(&mr).map(|sha| CommitId(sha.to_owned())))
    }

    async fn published_release(
        &self,
        repo: &RepoRef,
        tag: &str,
    ) -> PortResult<Option<PublishedRelease>> {
        let release: Option<Release> = self
            .api
            .get_optional(
                &format!("{}/releases/{}", self.project(repo)?, encode(tag)),
                &[],
            )
            .await?;
        Ok(release.map(|release| PublishedRelease {
            url: release.links.web,
            notes: release.description.unwrap_or_default(),
            published_at: release.released_at,
        }))
    }

    async fn publish_release(&self, repo: &RepoRef, draft: &ReleaseDraft) -> PortResult<String> {
        let project = self.project(repo)?;
        let existing: Option<Release> = self
            .api
            .get_optional(&format!("{project}/releases/{}", encode(&draft.tag)), &[])
            .await?;
        if let Some(release) = existing {
            debug!(%repo, tag = %draft.tag, "the release is already published");
            return Ok(release.links.web);
        }
        let release: Release = self
            .api
            .send(
                Method::Post,
                &format!("{project}/releases"),
                json!({
                    "tag_name": draft.tag,
                    "ref": draft.target.0,
                    "name": draft.tag,
                    "description": draft.notes,
                }),
            )
            .await
            .map_err(|e| match e {
                PortError::NotFound(what) => {
                    PortError::NotFound(format!("{what}: the commit {} to tag", draft.target))
                }
                other => other,
            })?;
        info!(%repo, tag = %draft.tag, url = %release.links.web, "published the release");
        Ok(release.links.web)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::api::tests::route;
    use crate::test_support::{PROJECT, forge, shop};

    fn merged(iid: u64, landed: &str, merged_at: &str) -> serde_json::Value {
        json!({
            "iid": iid, "source_project_id": 1, "title": format!("change {iid}"), "state": "merged",
            "web_url": format!("https://gitlab.corp.example/acme/shop/-/merge_requests/{iid}"),
            "sha": format!("head{iid}"), "labels": ["feature"], "updated_at": merged_at,
            "merged_at": merged_at, "merge_commit_sha": null, "squash_commit_sha": landed,
        })
    }

    fn project() -> crate::api::tests::Route {
        route(
            &format!("GET {PROJECT}"),
            json!({"id": 1, "path_with_namespace": "acme/shop", "default_branch": "main",
                   "http_url_to_repo": "https://gitlab.corp.example/acme/shop.git", "ci_config_path": null}),
        )
    }

    #[tokio::test]
    async fn reports_the_ci_of_a_commits_latest_branch_pipeline_neither_a_child_nor_a_tags() {
        let pipeline = |id: u64, git_ref: &str, status: &str, source: &str| json!({"id": id, "sha": "abc", "ref": git_ref, "status": status, "source": source, "created_at": "2026-12-01T10:00:00Z"});
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/pipelines?sha=abc&order_by=id&sort=desc"),
                json!([
                    pipeline(4, "v1.2.0", "running", "push"),
                    pipeline(3, "main", "failed", "parent_pipeline"),
                    pipeline(2, "main", "success", "push"),
                ]),
            ),
            route(
                &format!("GET {PROJECT}/pipelines?sha=abc&scope=branches&order_by=id&sort=desc"),
                json!([
                    pipeline(3, "main", "failed", "parent_pipeline"),
                    pipeline(2, "main", "success", "push")
                ]),
            ),
        ]);

        let status = forge
            .commit_ci(&shop(), &CommitId("abc".into()))
            .await
            .unwrap();

        assert_eq!(status, CiStatus::Green);
    }

    #[tokio::test]
    async fn reports_a_commit_awaiting_its_first_pipeline_as_pending_since_its_commit() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/pipelines?sha=abc&order_by=id&sort=desc"),
                json!([]),
            ),
            route(
                &format!("GET {PROJECT}/pipelines?sha=abc&scope=branches&order_by=id&sort=desc"),
                json!([]),
            ),
            project(),
            route(
                &format!("GET {PROJECT}/repository/commits/abc"),
                json!({"id": "abc", "committed_date": "2026-12-01T09:00:00Z"}),
            ),
            route(
                &format!("GET {PROJECT}/repository/files/.gitlab-ci.yml?ref=abc"),
                json!({"file_path": ".gitlab-ci.yml"}),
            ),
        ]);

        let status = forge
            .commit_ci(&shop(), &CommitId("abc".into()))
            .await
            .unwrap();

        assert_eq!(
            status,
            CiStatus::Pending {
                since: "2026-12-01T09:00:00Z".parse().unwrap()
            }
        );
    }

    #[tokio::test]
    async fn lists_the_merge_requests_landed_since_a_tag_in_merge_order() {
        let forge = forge(vec![
            project(),
            route(
                &format!("GET {PROJECT}/repository/tags/v1.1.0"),
                json!({"commit": {"id": "t1", "committed_date": "2026-11-01T00:00:00Z"}}),
            ),
            route(
                &format!("GET {PROJECT}/repository/compare?from=v1.1.0&to=main"),
                json!({"commits": [{"id": "s3"}, {"id": "s2"}]}),
            ),
            route(
                &format!(
                    "GET {PROJECT}/merge_requests?state=merged&target_branch=main&order_by=updated_at&sort=asc&updated_after=2026-11-01T00:00:00Z&per_page=100"
                ),
                json!([
                    merged(3, "s3", "2026-11-20T00:00:00Z"),
                    merged(1, "s1", "2026-10-30T00:00:00Z"),
                    merged(2, "s2", "2026-11-10T00:00:00Z"),
                ]),
            ),
        ]);

        let merged = forge
            .merged_pull_requests(&shop(), Some("v1.1.0".into()))
            .await
            .unwrap();

        let numbers: Vec<u64> = merged.iter().map(|m| m.number).collect();
        assert_eq!(numbers, [2, 3]);
        assert_eq!(merged[0].labels, ["feature"]);
    }

    #[tokio::test]
    async fn gives_the_squashed_commit_of_a_merged_merge_request() {
        let forge = forge(vec![route(
            &format!("GET {PROJECT}/merge_requests/3"),
            merged(3, "s3", "2026-11-20T00:00:00Z"),
        )]);

        let commit = forge
            .merge_commit(&PullRequestId {
                repo: shop(),
                number: 3,
            })
            .await
            .unwrap();

        assert_eq!(commit, Some(CommitId("s3".into())));
    }

    #[tokio::test]
    async fn gives_no_merge_commit_before_the_merge() {
        let mut open = merged(3, "s3", "2026-11-20T00:00:00Z");
        open["state"] = json!("opened");
        let forge = forge(vec![route(
            &format!("GET {PROJECT}/merge_requests/3"),
            open,
        )]);

        let commit = forge
            .merge_commit(&PullRequestId {
                repo: shop(),
                number: 3,
            })
            .await
            .unwrap();

        assert_eq!(commit, None);
    }

    fn draft() -> ReleaseDraft {
        ReleaseDraft {
            tag: "v1.2.0".into(),
            target: CommitId("abc".into()),
            notes: "- change 2".into(),
        }
    }

    #[tokio::test]
    async fn creates_the_tag_and_the_release_in_one_call() {
        let forge = forge(vec![
            route(&format!("GET {PROJECT}/releases/v1.2.0"), json!({"message": "404 Not Found"})).status(404),
            route(
                &format!("POST {PROJECT}/releases"),
                json!({"_links": {"self": "https://gitlab.corp.example/acme/shop/-/releases/v1.2.0"}}),
            )
            .expecting(json!({"tag_name": "v1.2.0", "ref": "abc", "name": "v1.2.0", "description": "- change 2"})),
        ]);

        let url = forge.publish_release(&shop(), &draft()).await.unwrap();

        assert_eq!(
            url,
            "https://gitlab.corp.example/acme/shop/-/releases/v1.2.0"
        );
    }

    #[tokio::test]
    async fn leaves_an_existing_release_as_it_is() {
        let forge = forge(vec![route(
            &format!("GET {PROJECT}/releases/v1.2.0"),
            json!({"_links": {"self": "https://gitlab.corp.example/acme/shop/-/releases/v1.2.0"}}),
        )]);

        let url = forge.publish_release(&shop(), &draft()).await.unwrap();

        assert_eq!(
            url,
            "https://gitlab.corp.example/acme/shop/-/releases/v1.2.0"
        );
    }

    #[tokio::test]
    async fn reads_a_published_release_with_its_notes() {
        let forge = forge(vec![route(
            &format!("GET {PROJECT}/releases/v1.2.0"),
            json!({
                "_links": {"self": "https://gitlab.corp.example/acme/shop/-/releases/v1.2.0"},
                "description": "## Fixes\n\n- change 2\n",
                "released_at": "2026-12-10T16:05:00Z",
            }),
        )]);

        let release = forge.published_release(&shop(), "v1.2.0").await.unwrap();

        assert_eq!(
            release,
            Some(PublishedRelease {
                url: "https://gitlab.corp.example/acme/shop/-/releases/v1.2.0".into(),
                notes: "## Fixes\n\n- change 2\n".into(),
                published_at: Some("2026-12-10T16:05:00Z".parse().unwrap()),
            })
        );
    }

    #[tokio::test]
    async fn finds_no_release_for_a_tag_without_one() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/releases/v9.0.0"),
                json!({"message": "404 Not Found"}),
            )
            .status(404),
        ]);

        let release = forge.published_release(&shop(), "v9.0.0").await.unwrap();

        assert_eq!(release, None);
    }

    #[tokio::test]
    async fn finds_no_commit_for_a_missing_tag() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}/repository/tags/v9.0.0"),
                json!({"message": "404 Tag Not Found"}),
            )
            .status(404),
        ]);

        let commit = forge.tag(&shop(), "v9.0.0").await.unwrap();

        assert_eq!(commit, None);
    }
}
