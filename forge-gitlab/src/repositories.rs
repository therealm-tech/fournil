use domain::ports::forge::{Repositories, RepositoryInfo};
use domain::ports::{PortError, PortResult};
use domain::repo::{ForgeId, RepoRef};
use domain::run::CommitId;
use tracing::debug;

use crate::GitlabForge;
use crate::api::{GitlabError, encode};
use crate::model::{Branch, Project};
use crate::transport::Transport;

impl<T: Transport> GitlabForge<T> {
    /// `None` for an empty repository, which has no default branch to work on.
    async fn info(&self, project: Project) -> PortResult<Option<RepositoryInfo>> {
        let Some(default_branch) = project.default_branch else {
            return Ok(None);
        };
        let branch: Option<Branch> = self
            .api
            .get_optional(
                &format!(
                    "projects/{}/repository/branches/{}",
                    project.id,
                    encode(&default_branch)
                ),
                &[],
            )
            .await?;
        Ok(branch.map(|branch| RepositoryInfo {
            repo: self.repo(&project.path_with_namespace),
            description: project.description.filter(|d| !d.is_empty()),
            default_branch,
            default_head: CommitId(branch.commit.id),
            required_check: project.only_allow_merge_if_pipeline_succeeds,
        }))
    }
}

impl<T: Transport> Repositories for GitlabForge<T> {
    async fn repository(&self, repo: &RepoRef) -> PortResult<RepositoryInfo> {
        let project = self.project_info(repo).await?;
        self.info(project)
            .await?
            .ok_or_else(|| PortError::NotFound(format!("the default branch of {repo}")))
    }

    async fn repositories(
        &self,
        forge: &ForgeId,
        namespace: &str,
    ) -> PortResult<Vec<RepositoryInfo>> {
        if *forge != self.forge {
            return Err(
                GitlabError::WrongForge(namespace.to_owned(), self.forge.to_string()).into(),
            );
        }
        let group = self
            .api
            .get_all(
                &format!("groups/{}/projects", encode(namespace)),
                &[
                    ("include_subgroups", "true"),
                    ("with_shared", "false"),
                    ("archived", "false"),
                ],
            )
            .await;
        let projects: Vec<Project> = match group {
            Err(PortError::NotFound(_)) => {
                self.api
                    .get_all(
                        &format!("users/{}/projects", encode(namespace)),
                        &[("archived", "false")],
                    )
                    .await?
            }
            other => other?,
        };
        let mut repositories = Vec::with_capacity(projects.len());
        for project in projects.into_iter().filter(|p| !p.archived) {
            if let Some(info) = self.info(project).await? {
                repositories.push(info);
            }
        }
        debug!(%forge, %namespace, count = repositories.len(), "listed the repositories");
        Ok(repositories)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::api::tests::route;
    use crate::test_support::{PROJECT, forge, shop};

    fn project(id: u64, path: &str, default_branch: Option<&str>) -> serde_json::Value {
        json!({
            "id": id,
            "path_with_namespace": path,
            "description": "",
            "default_branch": default_branch,
            "http_url_to_repo": format!("https://gitlab.corp.example/{path}.git"),
            "only_allow_merge_if_pipeline_succeeds": true,
        })
    }

    fn branch(sha: &str) -> serde_json::Value {
        json!({"commit": {"id": sha, "committed_date": "2026-12-01T10:00:00Z"}})
    }

    #[tokio::test]
    async fn describes_a_repository_with_its_default_heads_commit() {
        let forge = forge(vec![
            route(
                &format!("GET {PROJECT}"),
                project(1, "acme/shop", Some("main")),
            ),
            route("GET projects/1/repository/branches/main", branch("abc")),
        ]);

        let info = forge.repository(&shop()).await.unwrap();

        assert_eq!(
            info,
            RepositoryInfo {
                repo: shop(),
                description: None,
                default_branch: "main".into(),
                default_head: CommitId("abc".into()),
                required_check: true,
            }
        );
    }

    #[tokio::test]
    async fn lists_a_groups_projects_at_any_depth_but_the_empty_ones() {
        let forge = forge(vec![
            route(
                "GET groups/platform/projects?include_subgroups=true&with_shared=false&archived=false&per_page=100",
                json!([
                    project(2, "platform/auth", Some("main")),
                    project(3, "platform/infra/dns", Some("trunk")),
                    project(4, "platform/empty", None),
                ]),
            ),
            route("GET projects/2/repository/branches/main", branch("a2")),
            route("GET projects/3/repository/branches/trunk", branch("a3")),
        ]);

        let repos = forge
            .repositories(&ForgeId("corp".into()), "platform")
            .await
            .unwrap();

        let paths: Vec<_> = repos.iter().map(|r| r.repo.path.as_str()).collect();
        assert_eq!(paths, ["platform/auth", "platform/infra/dns"]);
    }

    #[tokio::test]
    async fn lists_a_users_projects_when_the_namespace_is_no_group() {
        let forge = forge(vec![
            route(
                "GET groups/alice/projects?include_subgroups=true&with_shared=false&archived=false&per_page=100",
                json!({"message": "404 Group Not Found"}),
            )
            .status(404),
            route(
                "GET users/alice/projects?archived=false&per_page=100",
                json!([project(5, "alice/tools", Some("main"))]),
            ),
            route("GET projects/5/repository/branches/main", branch("a5")),
        ]);

        let repos = forge
            .repositories(&ForgeId("corp".into()), "alice")
            .await
            .unwrap();

        assert_eq!(repos[0].repo, RepoRef::new("corp", "alice/tools"));
    }
}
