//! Forge adapter for GitLab, gitlab.com or self-managed, authenticated as a bot account with a
//! project or group access token.

mod api;
mod change_requests;
mod check;
mod ci;
mod model;
mod releases;
mod repositories;
mod tickets;
pub mod transport;

use std::collections::HashMap;
use std::path::Path;

use domain::ports::PortResult;
use domain::repo::{ForgeDirectory, ForgeId, RepoRef};
use domain::secret::Secret;
use domain::ticket::{Access, Account};
use tracing::debug;

pub use crate::api::GitlabError;
use crate::api::{Api, encode};
pub use crate::check::check_token;
use crate::model::{Member, User, access};
use crate::transport::{HttpTransport, Transport, TransportError};

/// One GitLab instance behind fournil's forge port.
pub struct GitlabForge<T = HttpTransport> {
    forge: ForgeId,
    directory: ForgeDirectory,
    token: Secret,
    api: Api<T>,
}

impl GitlabForge<HttpTransport> {
    /// The adapter of the forge `forge`, served at `web_url`, such as `https://gitlab.com`.
    /// `directory` resolves the `Depends-on:` entries that point to other forges.
    ///
    /// # Errors
    ///
    /// `web_url` is not an `https://` URL, or the TLS backend fails to initialise.
    pub fn new(
        forge: ForgeId,
        web_url: &str,
        token: Secret,
        directory: ForgeDirectory,
    ) -> Result<Self, TransportError> {
        let transport = HttpTransport::new(web_url, token.clone())?;
        Ok(Self::with_transport(forge, token, directory, transport))
    }
}

/// Reads an access token from the file the operator's configuration names.
///
/// # Errors
///
/// The file cannot be read.
pub fn read_token(path: &Path) -> std::io::Result<Secret> {
    Ok(Secret::new(std::fs::read_to_string(path)?.trim()))
}

impl<T: Transport> GitlabForge<T> {
    /// The adapter over another transport than HTTPS. `token` is what git pushes with.
    pub fn with_transport(
        forge: ForgeId,
        token: Secret,
        directory: ForgeDirectory,
        transport: T,
    ) -> Self {
        Self {
            forge,
            directory,
            token,
            api: Api::new(transport),
        }
    }

    /// The API path of a repository of this forge.
    fn project(&self, repo: &RepoRef) -> PortResult<String> {
        if repo.forge == self.forge {
            Ok(format!("projects/{}", encode(&repo.path)))
        } else {
            Err(GitlabError::WrongForge(repo.to_string(), self.forge.to_string()).into())
        }
    }

    fn repo(&self, path: &str) -> RepoRef {
        RepoRef {
            forge: self.forge.clone(),
            path: path.to_owned(),
        }
    }

    /// What `user` may do on the project, from their membership, direct or inherited.
    async fn account(&self, project: &str, user: &User) -> PortResult<Account> {
        let member: Option<Member> = self
            .api
            .get_optional(&format!("{project}/members/all/{}", user.id), &[])
            .await?;
        let access = member.map_or(Access::None, |m| access(m.access_level));
        debug!(%project, user = %user.username, ?access, "resolved an account's access");
        Ok(Account {
            login: user.username.clone(),
            access,
        })
    }
}

/// Resolves each account once per call that meets it several times.
struct Accounts<'a, T> {
    forge: &'a GitlabForge<T>,
    project: &'a str,
    known: HashMap<u64, Account>,
}

impl<'a, T: Transport> Accounts<'a, T> {
    fn new(forge: &'a GitlabForge<T>, project: &'a str) -> Self {
        Self {
            forge,
            project,
            known: HashMap::new(),
        }
    }

    async fn get(&mut self, user: &User) -> PortResult<Account> {
        if let Some(account) = self.known.get(&user.id) {
            return Ok(account.clone());
        }
        let account = self.forge.account(self.project, user).await?;
        self.known.insert(user.id, account.clone());
        Ok(account)
    }
}

#[cfg(test)]
mod test_support {
    use domain::repo::{ForgeDirectory, ForgeId, ForgeKind, RepoRef};
    use domain::ticket::{IssueNumber, TicketId};

    use super::GitlabForge;
    use crate::api::tests::{Route, route, transport};
    use crate::transport::MockTransport;

    pub const PROJECT: &str = "projects/acme%2Fshop";

    pub fn forge(routes: Vec<Route>) -> GitlabForge<MockTransport> {
        let directory = ForgeDirectory::default()
            .with(
                &ForgeId("corp".into()),
                ForgeKind::Gitlab,
                "https://gitlab.corp.example",
            )
            .with(
                &ForgeId("github".into()),
                ForgeKind::Github,
                "https://github.com",
            );
        GitlabForge::with_transport(
            ForgeId("corp".into()),
            domain::secret::Secret::new("glpat-test"),
            directory,
            transport(routes),
        )
    }

    pub fn shop() -> RepoRef {
        RepoRef::new("corp", "acme/shop")
    }

    pub fn ticket(issue: u64) -> TicketId {
        TicketId {
            repo: shop(),
            issue: IssueNumber(issue),
        }
    }

    pub fn user(id: u64, username: &str) -> serde_json::Value {
        serde_json::json!({"id": id, "username": username})
    }

    /// The membership lookup of a user, answered with a GitLab access level, or 404 for none.
    pub fn member(id: u64, level: Option<u32>) -> Route {
        let target = format!("GET {PROJECT}/members/all/{id}");
        match level {
            Some(level) => route(&target, serde_json::json!({"access_level": level})),
            None => route(&target, serde_json::json!({"message": "404 Not found"})).status(404),
        }
    }
}
