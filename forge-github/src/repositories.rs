use domain::ports::PortResult;
use domain::ports::forge::{Repositories, RepositoryInfo};
use domain::repo::{ForgeId, RepoRef};
use domain::run::CommitId;
use tracing::debug;

use crate::api::other;
use crate::model::Repository;
use crate::{GithubError, GithubForge, Location};

impl GithubForge {
    async fn info(&self, at: &Location, repository: Repository) -> PortResult<RepositoryInfo> {
        let (head, required) = self.branch(at, &repository.default_branch).await?;
        Ok(RepositoryInfo {
            repo: RepoRef {
                forge: self.forge.clone(),
                path: repository.full_name,
            },
            description: repository.description.filter(|d| !d.is_empty()),
            default_branch: repository.default_branch,
            default_head: CommitId(head),
            required_check: !required.is_empty(),
        })
    }
}

impl Repositories for GithubForge {
    async fn repository(&self, repo: &RepoRef) -> PortResult<RepositoryInfo> {
        let at = self.locate(repo)?;
        let repository: Repository = self.api.get(&at.owner, &at.base).await?;
        self.info(&at, repository).await
    }

    /// GitHub has no nested namespaces: `namespace` is an owner, and the repositories are
    /// those of it the app's installation can reach.
    async fn repositories(
        &self,
        forge: &ForgeId,
        namespace: &str,
    ) -> PortResult<Vec<RepositoryInfo>> {
        if *forge != self.forge {
            return Err(other(GithubError::ForeignRepo(
                RepoRef {
                    forge: forge.clone(),
                    path: namespace.to_owned(),
                },
                self.forge.clone(),
            )));
        }
        let reachable: Vec<Repository> = self
            .api
            .list_in(namespace, "/installation/repositories", "repositories")
            .await?;
        let prefix = format!("{}/", namespace.to_lowercase());
        let mut infos = Vec::new();
        for repository in reachable
            .into_iter()
            .filter(|r| r.full_name.to_lowercase().starts_with(&prefix))
        {
            let at = self.locate(&RepoRef {
                forge: self.forge.clone(),
                path: repository.full_name.clone(),
            })?;
            infos.push(self.info(&at, repository).await?);
        }
        debug!(
            namespace,
            repositories = infos.len(),
            "listed a namespace's repositories"
        );
        Ok(infos)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing::{BASE, forge, main_branch, repo, respond};

    async fn shop(server: &wiremock::MockServer) {
        respond(
            server,
            "GET",
            BASE,
            200,
            json!({ "full_name": "acme/shop", "description": "The shop", "default_branch": "main" }),
        )
        .await;
    }

    #[tokio::test]
    async fn reads_a_repository_whose_ruleset_requires_a_check() {
        let (server, forge) = forge().await;
        shop(&server).await;
        main_branch(&server, "main1", &["test"]).await;

        let info = forge.repository(&repo()).await.unwrap();

        assert_eq!(
            info,
            RepositoryInfo {
                repo: repo(),
                description: Some("The shop".into()),
                default_branch: "main".into(),
                default_head: CommitId("main1".into()),
                required_check: true,
            }
        );
    }

    #[tokio::test]
    async fn a_classic_branch_protection_also_requires_a_check() {
        let (server, forge) = forge().await;
        shop(&server).await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/branches/main"),
            200,
            json!({ "commit": { "sha": "main1" },
                    "protection": { "required_status_checks": { "contexts": ["ci"] } } }),
        )
        .await;
        respond(
            &server,
            "GET",
            &format!("{BASE}/rules/branches/main"),
            200,
            json!([]),
        )
        .await;

        let info = forge.repository(&repo()).await.unwrap();

        assert!(info.required_check);
    }

    #[tokio::test]
    async fn a_branch_requiring_nothing_has_no_required_check() {
        let (server, forge) = forge().await;
        shop(&server).await;
        main_branch(&server, "main1", &[]).await;

        let info = forge.repository(&repo()).await.unwrap();

        assert!(!info.required_check);
    }

    #[tokio::test]
    async fn lists_the_repositories_of_an_owner_the_app_reaches() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            "/installation/repositories",
            200,
            json!({ "repositories": [
                { "full_name": "acme/shop", "default_branch": "main" },
                { "full_name": "acmeish/other", "default_branch": "main" },
            ] }),
        )
        .await;
        main_branch(&server, "main1", &[]).await;

        let infos = forge
            .repositories(&ForgeId("github".into()), "acme")
            .await
            .unwrap();

        let repos: Vec<_> = infos.into_iter().map(|i| i.repo).collect();
        assert_eq!(repos, [repo()]);
    }

    #[tokio::test]
    async fn refuses_to_list_another_forges_repositories() {
        let (_server, forge) = forge().await;

        let result = forge.repositories(&ForgeId("corp".into()), "acme").await;

        assert!(matches!(result, Err(domain::ports::PortError::Other(_))));
    }
}
