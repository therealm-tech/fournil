//! The repositories a run reads: its target, and the mirrors of its project in its workspace.

use std::collections::BTreeMap;

use domain::config::{ProjectConfig, RepositoryConfig};
use domain::ports::PortResult;
use domain::ports::forge::{ChangeRequests, Repositories, RepositoryInfo};
use domain::repo::RepoRef;
use domain::run::MirrorSpec;
use tracing::debug;

/// Every repository the project's agents of one workspace read: the managed repositories that
/// workspace `holds`, and the project's context, the context's patterns resolved against what
/// the operator's credential sees.
///
/// # Errors
///
/// The first forge call that fails: a run never starts with part of its context missing.
pub async fn project_repositories(
    forge: &(impl ChangeRequests + Repositories),
    project: &ProjectConfig,
    holds: impl Fn(&RepoRef) -> bool,
) -> PortResult<Vec<MirrorSpec>> {
    let mut repositories = BTreeMap::<RepoRef, RepositoryInfo>::new();
    for managed in project.repositories.iter().map(RepositoryConfig::repo) {
        if !holds(&managed) {
            continue;
        }
        let info = forge.repository(&managed).await?;
        repositories.insert(info.repo.clone(), info);
    }
    for pattern in &project.context {
        let namespace = pattern
            .path
            .strip_suffix("/**")
            .or_else(|| pattern.path.strip_suffix("/*"));
        if let Some(namespace) = namespace {
            for info in forge.repositories(&pattern.forge, namespace).await? {
                if pattern.matches(&info.repo) {
                    repositories.insert(info.repo.clone(), info);
                }
            }
        } else {
            let repo = RepoRef {
                forge: pattern.forge.clone(),
                path: pattern.path.clone(),
            };
            let info = forge.repository(&repo).await?;
            repositories.insert(info.repo.clone(), info);
        }
    }
    let mut mirrors = Vec::with_capacity(repositories.len());
    for (repo, info) in repositories {
        let remote = forge.remote(&repo).await?;
        mirrors.push(MirrorSpec {
            repo,
            remote,
            head: info.default_head,
            default_branch: info.default_branch,
            description: info.description,
        });
    }
    debug!(project = %project.name, mirrors = mirrors.len(), "resolved the project's repositories");
    Ok(mirrors)
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use domain::outcome::Verdict;
    use domain::ports::forge::{
        CiFailure, PullRequest, PullRequestDraft, PullRequestId, RepositoryInfo,
    };
    use domain::release::Release;
    use domain::repo::ForgeId;
    use domain::run::{CommitId, GitRemote, RunId};
    use domain::secret::Secret;
    use domain::ticket::TicketId;
    use mockall::predicate::eq;

    use super::*;

    mockall::mock! {
        Forge {}

        impl ChangeRequests for Forge {
            fn remote(&self, repo: &RepoRef) -> impl Future<Output = PortResult<GitRemote>> + Send;
            fn pull_request(&self, ticket: &TicketId) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
            fn open_pull_request(&self, ticket: &TicketId, draft: &PullRequestDraft) -> impl Future<Output = PortResult<PullRequest>> + Send;
            fn ci_failures(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<Vec<CiFailure>>> + Send;
            fn rerun_ci(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<()>> + Send;
            fn release_pull_request(&self, release: &Release) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
            fn open_release_pull_request(&self, release: &Release, draft: &PullRequestDraft) -> impl Future<Output = PortResult<PullRequest>> + Send;
            fn pull_request_body(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<String>> + Send;
            fn post_verdict(&self, pull_request: &PullRequestId, run: &RunId, verdict: &Verdict) -> impl Future<Output = PortResult<()>> + Send;
            fn enable_auto_merge(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<()>> + Send;
        }

        impl Repositories for Forge {
            fn repository(&self, repo: &RepoRef) -> impl Future<Output = PortResult<RepositoryInfo>> + Send;
            fn repositories(&self, forge: &ForgeId, namespace: &str) -> impl Future<Output = PortResult<Vec<RepositoryInfo>>> + Send;
        }
    }

    fn info(forge: &str, path: &str) -> RepositoryInfo {
        RepositoryInfo {
            repo: RepoRef::new(forge, path),
            description: None,
            default_branch: "main".into(),
            default_head: CommitId(format!("{path}-head")),
            required_check: true,
        }
    }

    fn project() -> ProjectConfig {
        serde_json::from_value(serde_json::json!({
            "name": "shop",
            "repositories": [
                {"forge": "github", "path": "acme/shop"},
                {"forge": "corp", "path": "platform/auth"},
            ],
            "context": [
                {"forge": "corp", "path": "platform/libs/*"},
                {"forge": "github", "path": "acme/docs"},
            ],
        }))
        .unwrap()
    }

    fn forge() -> MockForge {
        let mut forge = MockForge::new();
        forge.expect_repository().returning(|repo| {
            let info = info(&repo.forge.0, &repo.path);
            Box::pin(async move { Ok(info) })
        });
        forge
            .expect_repositories()
            .with(eq(ForgeId("corp".into())), eq("platform/libs"))
            .returning(|_, _| {
                Box::pin(async {
                    Ok(vec![
                        info("corp", "platform/libs/proto"),
                        info("corp", "platform/libs/deep/nested"),
                    ])
                })
            });
        forge.expect_remote().returning(|repo| {
            let remote = GitRemote {
                url: format!("https://example.com/{}.git", repo.path),
                username: "x-access-token".into(),
                token: Secret::new("t"),
            };
            Box::pin(async move { Ok(remote) })
        });
        forge
    }

    #[tokio::test]
    async fn mirrors_the_managed_repositories_and_the_context_the_patterns_match() {
        let forge = forge();

        let mirrors = project_repositories(&forge, &project(), |_| true)
            .await
            .unwrap();

        let repos: Vec<_> = mirrors.iter().map(|m| m.repo.to_string()).collect();
        assert_eq!(
            repos,
            [
                "corp:platform/auth",
                "corp:platform/libs/proto",
                "github:acme/docs",
                "github:acme/shop",
            ]
        );
        assert_eq!(mirrors[0].head, CommitId("platform/auth-head".into()));
    }

    #[tokio::test]
    async fn leaves_out_the_managed_repositories_the_workspace_does_not_hold() {
        let forge = forge();
        let auth = RepoRef::new("corp", "platform/auth");

        let mirrors = project_repositories(&forge, &project(), |repo| *repo != auth)
            .await
            .unwrap();

        assert!(mirrors.iter().all(|m| m.repo != auth), "{mirrors:?}");
    }

    #[tokio::test]
    async fn starts_no_run_with_part_of_its_context_missing() {
        let mut forge = forge();
        forge.checkpoint();
        forge.expect_repository().returning(|_| {
            Box::pin(async { Err(domain::ports::PortError::Denied("no access".into())) })
        });

        let mirrors = project_repositories(&forge, &project(), |_| true).await;

        assert!(mirrors.is_err());
    }
}
