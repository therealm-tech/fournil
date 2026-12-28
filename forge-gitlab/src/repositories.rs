use std::collections::BTreeSet;

use domain::connection::ReachableRepository;
use domain::ports::forge::{Repositories, RepositoryInfo};
use domain::ports::{PortError, PortResult};
use domain::repo::RepoRef;
use domain::run::CommitId;

use crate::GitlabForge;
use crate::api::encode;
use crate::model::{Branch, ListedProject, Project};
use crate::transport::Transport;

/// The access level that may change a project's settings.
const MAINTAINER: &str = "40";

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
}

impl<T: Transport> GitlabForge<T> {
    /// The projects the token's account is a member of, archived ones aside, up to `limit`. It
    /// administers those where it is a maintainer or an owner.
    ///
    /// # Errors
    ///
    /// What GitLab answered.
    pub async fn reachable(&self, limit: usize) -> PortResult<Vec<ReachableRepository>> {
        let member = [
            ("membership", "true"),
            ("archived", "false"),
            ("simple", "true"),
            ("order_by", "id"),
        ];
        let maintainer = [&member[..], &[("min_access_level", MAINTAINER)]].concat();
        let administered: Vec<ListedProject> =
            self.api.get_first("projects", &maintainer, limit).await?;
        let administered: BTreeSet<String> = administered
            .into_iter()
            .map(|p| p.path_with_namespace)
            .collect();
        let all: Vec<ListedProject> = self.api.get_first("projects", &member, limit).await?;
        Ok(all
            .into_iter()
            .map(|p| ReachableRepository {
                administered: administered.contains(&p.path_with_namespace),
                path: p.path_with_namespace,
            })
            .collect())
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
    async fn lists_what_the_token_reaches_and_what_its_account_maintains() {
        let member = "GET projects?membership=true&archived=false&simple=true&order_by=id";
        let listed = |paths: &[&str]| {
            json!(
                paths
                    .iter()
                    .map(|path| json!({"path_with_namespace": path}))
                    .collect::<Vec<_>>()
            )
        };
        let forge = forge(vec![
            route(
                &format!("{member}&min_access_level=40&per_page=100"),
                listed(&["platform/auth"]),
            ),
            route(
                &format!("{member}&per_page=100"),
                listed(&["platform/auth", "platform/infra/dns"]),
            ),
        ]);

        let repositories = forge.reachable(10).await.unwrap();

        let reached = |path: &str, administered| ReachableRepository {
            path: path.to_owned(),
            administered,
        };
        assert_eq!(
            repositories,
            [
                reached("platform/auth", true),
                reached("platform/infra/dns", false)
            ]
        );
    }
}
