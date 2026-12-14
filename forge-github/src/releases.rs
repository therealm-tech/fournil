use std::collections::BTreeMap;

use domain::ports::PortResult;
use domain::ports::forge::{
    CiStatus, MergedPullRequest, PublishedRelease, PullRequestId, ReleaseDraft, Releases,
};
use domain::repo::RepoRef;
use domain::run::CommitId;
use reqwest::Method;
use serde_json::json;
use tracing::{debug, info};

use crate::GithubForge;
use crate::api::encode;
use crate::model::{Commit, GitRef, PullRequest, Release, Repository};

fn merged(pull: PullRequest) -> MergedPullRequest {
    MergedPullRequest {
        number: pull.number,
        title: pull.title,
        labels: pull.labels.into_iter().map(|l| l.name).collect(),
        url: pull.html_url,
    }
}

impl Releases for GithubForge {
    async fn commit_ci(&self, repo: &RepoRef, commit: &CommitId) -> PortResult<CiStatus> {
        let at = self.locate(repo)?;
        let repository: Repository = self.api.get(&at.owner, &at.base).await?;
        self.ci(&at, &commit.0, &repository.default_branch).await
    }

    async fn close_milestone(&self, repo: &RepoRef, milestone: u64) -> PortResult<()> {
        let at = self.locate(repo)?;
        self.api
            .send_empty(
                &at.owner,
                Method::PATCH,
                &format!("{}/milestones/{milestone}", at.base),
                Some(&json!({ "state": "closed" })),
            )
            .await?;
        info!(%repo, milestone, "closed a milestone");
        Ok(())
    }

    async fn tag(&self, repo: &RepoRef, name: &str) -> PortResult<Option<CommitId>> {
        let at = self.locate(repo)?;
        let path = format!("{}/git/ref/tags/{}", at.base, encode(name));
        let Some(found) = self.api.get_optional::<GitRef>(&at.owner, &path).await? else {
            return Ok(None);
        };
        let mut object = found.object;
        // An annotated tag points to a tag object, which points to the commit.
        while object.kind == "tag" {
            let path = format!("{}/git/tags/{}", at.base, object.sha);
            object = self.api.get::<GitRef>(&at.owner, &path).await?.object;
        }
        Ok(Some(CommitId(object.sha)))
    }

    async fn merged_pull_requests(
        &self,
        repo: &RepoRef,
        since_tag: Option<String>,
    ) -> PortResult<Vec<MergedPullRequest>> {
        let at = self.locate(repo)?;
        let repository: Repository = self.api.get(&at.owner, &at.base).await?;
        let branch = repository.default_branch;
        let Some(tag) = since_tag else {
            let path = format!("{}/pulls?state=closed&base={}", at.base, encode(&branch));
            let pulls: Vec<PullRequest> = self.api.list(&at.owner, &path).await?;
            let mut merged: Vec<_> = pulls
                .into_iter()
                .filter(|p| p.merged_at.is_some())
                .map(merged)
                .collect();
            merged.sort_by_key(|p| p.number);
            return Ok(merged);
        };
        let path = format!("{}/compare/{}...{}", at.base, encode(&tag), encode(&branch));
        let commits: Vec<Commit> = self.api.list_in(&at.owner, &path, "commits").await?;
        let mut found = BTreeMap::new();
        for Commit { sha } in &commits {
            let pulls: Vec<PullRequest> = self
                .api
                .list(&at.owner, &format!("{}/commits/{sha}/pulls", at.base))
                .await?;
            for pull in pulls
                .into_iter()
                .filter(|p| p.merged_at.is_some() && p.base.name == branch)
            {
                found.entry(pull.number).or_insert_with(|| merged(pull));
            }
        }
        debug!(%repo, tag, commits = commits.len(), pulls = found.len(), "listed the pull requests merged since a tag");
        Ok(found.into_values().collect())
    }

    async fn merge_commit(&self, pull_request: &PullRequestId) -> PortResult<Option<CommitId>> {
        let at = self.locate(&pull_request.repo)?;
        let pull = self.pull(&at, pull_request.number).await?;
        Ok(pull.merged_at.and(pull.merge_commit_sha).map(CommitId))
    }

    async fn published_release(
        &self,
        repo: &RepoRef,
        tag: &str,
    ) -> PortResult<Option<PublishedRelease>> {
        let at = self.locate(repo)?;
        let path = format!("{}/releases/tags/{}", at.base, encode(tag));
        let found = self.api.get_optional::<Release>(&at.owner, &path).await?;
        Ok(found.map(|release| PublishedRelease {
            url: release.html_url,
            notes: release.body.unwrap_or_default(),
            published_at: release.published_at,
        }))
    }

    async fn publish_release(&self, repo: &RepoRef, draft: &ReleaseDraft) -> PortResult<String> {
        let at = self.locate(repo)?;
        let path = format!("{}/releases/tags/{}", at.base, encode(&draft.tag));
        if let Some(existing) = self.api.get_optional::<Release>(&at.owner, &path).await? {
            debug!(%repo, tag = draft.tag, "the release already exists");
            return Ok(existing.html_url);
        }
        // One call creates the tag on the target and the release, so neither exists alone.
        let created: Release = self
            .api
            .send(
                &at.owner,
                Method::POST,
                &format!("{}/releases", at.base),
                &json!({
                    "tag_name": draft.tag,
                    "target_commitish": draft.target.0,
                    "name": draft.tag,
                    "body": draft.notes,
                }),
            )
            .await?;
        info!(%repo, tag = draft.tag, url = created.html_url, "published a release");
        Ok(created.html_url)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::MockServer;

    use super::*;
    use crate::testing::{BASE, body, checks, forge, main_branch, received, repo, respond};

    async fn shop(server: &MockServer) {
        respond(
            server,
            "GET",
            BASE,
            200,
            json!({ "full_name": "acme/shop", "default_branch": "main" }),
        )
        .await;
    }

    fn pull(number: u64, merged: bool, base: &str) -> Value {
        json!({
            "number": number, "node_id": "n", "state": "closed",
            "html_url": format!("https://github.com/acme/shop/pull/{number}"),
            "merged_at": merged.then_some("2026-12-01T00:00:00Z"),
            "head": { "ref": "x", "sha": "h" }, "base": { "ref": base, "sha": "b" },
            "title": format!("Change {number}"), "labels": [{ "name": "enhancement" }],
        })
    }

    #[tokio::test]
    async fn reads_the_commit_of_a_lightweight_tag() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/git/ref/tags/v1.0.0"),
            200,
            json!({ "object": { "type": "commit", "sha": "c1" } }),
        )
        .await;

        let commit = forge.tag(&repo(), "v1.0.0").await.unwrap();

        assert_eq!(commit, Some(CommitId("c1".into())));
    }

    #[tokio::test]
    async fn follows_an_annotated_tag_to_its_commit() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/git/ref/tags/v1.0.0"),
            200,
            json!({ "object": { "type": "tag", "sha": "t1" } }),
        )
        .await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/git/tags/t1"),
            200,
            json!({ "object": { "type": "commit", "sha": "c1" } }),
        )
        .await;

        let commit = forge.tag(&repo(), "v1.0.0").await.unwrap();

        assert_eq!(commit, Some(CommitId("c1".into())));
    }

    #[tokio::test]
    async fn a_missing_tag_is_none() {
        let (_server, forge) = forge().await;

        let commit = forge.tag(&repo(), "v9.9.9").await.unwrap();

        assert_eq!(commit, None);
    }

    #[tokio::test]
    async fn lists_each_pull_request_merged_on_the_default_branch_since_a_tag_once() {
        let (server, forge) = forge().await;
        shop(&server).await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/compare/v1.0.0...main"),
            200,
            json!({ "commits": [{ "sha": "a" }, { "sha": "b" }] }),
        )
        .await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/commits/a/pulls"),
            200,
            json!([pull(6, true, "main")]),
        )
        .await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/commits/b/pulls"),
            200,
            json!([
                pull(6, true, "main"),
                pull(5, true, "main"),
                pull(7, false, "main"),
                pull(8, true, "next")
            ]),
        )
        .await;

        let merged = forge
            .merged_pull_requests(&repo(), Some("v1.0.0".into()))
            .await
            .unwrap();

        assert_eq!(
            merged,
            [5, 6].map(|n| MergedPullRequest {
                number: n,
                title: format!("Change {n}"),
                labels: vec!["enhancement".into()],
                url: format!("https://github.com/acme/shop/pull/{n}"),
            })
        );
    }

    #[tokio::test]
    async fn lists_every_merged_pull_request_without_a_previous_tag() {
        let (server, forge) = forge().await;
        shop(&server).await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/pulls"),
            200,
            json!([pull(3, true, "main"), pull(2, false, "main")]),
        )
        .await;

        let merged = forge.merged_pull_requests(&repo(), None).await.unwrap();

        let numbers: Vec<_> = merged.iter().map(|p| p.number).collect();
        assert_eq!(numbers, [3]);
        let asked = &received(&server, "GET", &format!("{BASE}/pulls")).await[0];
        assert!(asked.url.query().unwrap().contains("base=main"));
    }

    #[tokio::test]
    async fn a_merged_pull_request_landed_as_its_merge_commit() {
        let (server, forge) = forge().await;
        let mut merged = pull(40, true, "main");
        merged["merge_commit_sha"] = json!("squash1");
        respond(&server, "GET", &format!("{BASE}/pulls/40"), 200, merged).await;

        let commit = forge
            .merge_commit(&PullRequestId {
                repo: repo(),
                number: 40,
            })
            .await
            .unwrap();

        assert_eq!(commit, Some(CommitId("squash1".into())));
    }

    #[tokio::test]
    async fn a_pull_request_not_merged_has_no_merge_commit() {
        let (server, forge) = forge().await;
        let mut open = pull(40, false, "main");
        open["merge_commit_sha"] = json!("test-merge1");
        respond(&server, "GET", &format!("{BASE}/pulls/40"), 200, open).await;

        let commit = forge
            .merge_commit(&PullRequestId {
                repo: repo(),
                number: 40,
            })
            .await
            .unwrap();

        assert_eq!(commit, None);
    }

    fn draft() -> ReleaseDraft {
        ReleaseDraft {
            tag: "v1.2.0".into(),
            target: CommitId("merge1".into()),
            notes: "- Change 5".into(),
        }
    }

    #[tokio::test]
    async fn creates_the_tag_and_the_release_in_one_call() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "POST",
            &format!("{BASE}/releases"),
            201,
            json!({ "html_url": "https://github.com/acme/shop/releases/v1.2.0" }),
        )
        .await;

        let url = forge.publish_release(&repo(), &draft()).await.unwrap();

        assert_eq!(url, "https://github.com/acme/shop/releases/v1.2.0");
        let sent = body(&received(&server, "POST", &format!("{BASE}/releases")).await[0]);
        assert_eq!(
            sent,
            json!({ "tag_name": "v1.2.0", "target_commitish": "merge1", "name": "v1.2.0", "body": "- Change 5" })
        );
    }

    #[tokio::test]
    async fn leaves_an_existing_release_as_it_is() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/releases/tags/v1.2.0"),
            200,
            json!({ "html_url": "https://github.com/acme/shop/releases/v1.2.0" }),
        )
        .await;

        let url = forge.publish_release(&repo(), &draft()).await.unwrap();

        assert_eq!(url, "https://github.com/acme/shop/releases/v1.2.0");
        assert!(
            received(&server, "POST", &format!("{BASE}/releases"))
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn reads_a_published_release_with_its_notes() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/releases/tags/v1.2.0"),
            200,
            json!({
                "html_url": "https://github.com/acme/shop/releases/v1.2.0",
                "body": "## Fixes\n\n- Change 5\n",
                "published_at": "2026-12-10T16:05:00Z",
            }),
        )
        .await;

        let release = forge.published_release(&repo(), "v1.2.0").await.unwrap();

        assert_eq!(
            release,
            Some(PublishedRelease {
                url: "https://github.com/acme/shop/releases/v1.2.0".into(),
                notes: "## Fixes\n\n- Change 5\n".into(),
                published_at: Some("2026-12-10T16:05:00Z".parse().unwrap()),
            })
        );
    }

    #[tokio::test]
    async fn finds_no_release_for_a_tag_without_one() {
        let (_server, forge) = forge().await;

        let release = forge.published_release(&repo(), "v9.9.9").await.unwrap();

        assert_eq!(release, None);
    }

    #[tokio::test]
    async fn closes_a_milestone() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "PATCH",
            &format!("{BASE}/milestones/3"),
            200,
            json!({}),
        )
        .await;

        forge.close_milestone(&repo(), 3).await.unwrap();

        let sent = body(&received(&server, "PATCH", &format!("{BASE}/milestones/3")).await[0]);
        assert_eq!(sent, json!({ "state": "closed" }));
    }

    #[tokio::test]
    async fn reads_the_ci_of_a_default_branch_commit() {
        let (server, forge) = forge().await;
        shop(&server).await;
        main_branch(&server, "c1", &["test"]).await;
        checks(
            &server,
            "c1",
            json!([{ "id": 1, "name": "test", "status": "completed", "conclusion": "success" }]),
            json!([]),
        )
        .await;

        let status = forge
            .commit_ci(&repo(), &CommitId("c1".into()))
            .await
            .unwrap();

        assert_eq!(status, CiStatus::Green);
    }
}
