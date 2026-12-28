use domain::connection::ReachableRepository;
use domain::ports::forge::{Repositories, RepositoryInfo};
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::CommitId;
use serde::Deserialize;
use tracing::info;

use crate::model::Repository;
use crate::{GithubForge, Location};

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
}

impl GithubForge {
    /// The repositories the credential reaches, archived ones aside, up to `limit`. An app's are
    /// all administered by who installed it: GitHub lets no one else.
    ///
    /// # Errors
    ///
    /// What GitHub answered. An owner that suspended the app is left out instead.
    pub async fn reachable(&self, limit: usize) -> PortResult<Vec<ReachableRepository>> {
        let Some(owners) = self.api.owners().await? else {
            let listed: Vec<Listed> = self.api.list_first("", "/user/repos", limit).await?;
            return Ok(listed.into_iter().filter_map(Listed::reachable).collect());
        };
        let mut found = Vec::new();
        for owner in owners {
            let left = limit.saturating_sub(found.len());
            let listed: Vec<Listed> = match self
                .api
                .list_first_in(&owner, "/installation/repositories", "repositories", left)
                .await
            {
                Ok(listed) => listed,
                Err(PortError::Denied(reason)) => {
                    info!(
                        owner,
                        reason, "cannot list the repositories of an installation"
                    );
                    continue;
                }
                Err(error) => return Err(error),
            };
            found.extend(
                listed
                    .into_iter()
                    .filter_map(Listed::reachable)
                    .map(|repository| ReachableRepository {
                        administered: true,
                        ..repository
                    }),
            );
        }
        Ok(found)
    }
}

#[derive(Deserialize)]
struct Listed {
    full_name: String,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    permissions: Permissions,
}

#[derive(Default, Deserialize)]
struct Permissions {
    #[serde(default)]
    admin: bool,
}

impl Listed {
    fn reachable(self) -> Option<ReachableRepository> {
        (!self.archived).then_some(ReachableRepository {
            path: self.full_name,
            administered: self.permissions.admin,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use domain::ports::forge::ChangeRequests;

    use crate::testing::{BASE, TOKEN, forge, forge_with_token, main_branch, repo, respond};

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

    fn reached(path: &str, administered: bool) -> ReachableRepository {
        ReachableRepository {
            path: path.to_owned(),
            administered,
        }
    }

    #[tokio::test]
    async fn lists_what_an_app_reaches_as_administered() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            "/installation/repositories",
            200,
            json!({ "repositories": [
                { "full_name": "acme/shop", "permissions": { "admin": false } },
                { "full_name": "acme/old", "archived": true },
            ] }),
        )
        .await;

        let listed = forge.reachable(10).await.unwrap();

        assert_eq!(listed, [reached("acme/shop", true)]);
    }

    #[tokio::test]
    async fn lists_nothing_of_an_owner_that_suspended_the_app() {
        let (server, forge) = forge().await;
        respond(
            &server,
            "GET",
            "/installation/repositories",
            403,
            json!({ "message": "This installation has been suspended" }),
        )
        .await;

        let listed = forge.reachable(10).await.unwrap();

        assert_eq!(listed, []);
    }

    #[tokio::test]
    async fn lists_what_a_token_reaches_and_what_its_owner_administers() {
        let (server, forge) = forge_with_token().await;
        respond(
            &server,
            "GET",
            "/user/repos",
            200,
            json!([
                { "full_name": "acme/shop", "permissions": { "admin": true } },
                { "full_name": "corp/libs", "permissions": { "admin": false, "push": true } },
                { "full_name": "corp/old", "archived": true, "permissions": { "admin": true } },
            ]),
        )
        .await;

        let listed = forge.reachable(10).await.unwrap();

        assert_eq!(
            listed,
            [reached("acme/shop", true), reached("corp/libs", false)]
        );
    }

    #[tokio::test]
    async fn lists_no_more_than_asked() {
        let (server, forge) = forge_with_token().await;
        let many: Vec<_> = (0..5)
            .map(|i| json!({ "full_name": format!("acme/r{i}") }))
            .collect();
        respond(&server, "GET", "/user/repos", 200, json!(many)).await;

        let listed = forge.reachable(3).await.unwrap();

        assert_eq!(listed.len(), 3);
    }

    #[tokio::test]
    async fn gives_git_the_personal_access_token_itself() {
        let (_server, forge) = forge_with_token().await;

        let remote = forge.remote(&repo()).await.unwrap();

        assert_eq!(remote.url, "https://github.com/acme/shop.git");
        assert_eq!(remote.token.expose(), TOKEN);
    }
}
