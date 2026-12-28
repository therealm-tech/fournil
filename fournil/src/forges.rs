//! Routes every forge call to the connection of the workspace its repository is attached to.
//!
//! Each loop holds [`Forges`] of its own, which it refreshes from the database as it starts: all
//! it then does goes through the credentials of the workspaces it read at that time.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use domain::config::{AllowedHosts, ModelProvidersConfig};
use domain::connection::ConnectionKind;
use domain::outcome::Verdict;
use domain::ports::forge::{
    ChangeRequests, CiFailure, Holders, PullRequest, PullRequestDraft, PullRequestId, Repositories,
    RepositoryInfo, Tickets,
};
use domain::ports::{PortError, PortResult};
use domain::repo::{ForgeId, RepoRef};
use domain::repository::Usage;
use domain::run::{CommitId, GitRemote, MirrorSpec, RunId};
use domain::ticket::{Comment, DependencyStatus, Issue, TicketDraft, TicketId, TicketState};
use forge_github::{Credential, GithubError, GithubForge};
use forge_gitlab::GitlabForge;
use forge_gitlab::transport::TransportError;
use store_postgres::Database;
use store_postgres::connections::Due;
use store_postgres::credentials::{CredentialError, KeyError, Keyring, LegacyKey, OpeningKey};
use store_postgres::repositories::Holding;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Why a connection serves no repository.
#[derive(Debug, thiserror::Error)]
enum ConnectError {
    #[error("fournil has no `[model_providers] private_key_file` to open its credential")]
    NoKeyFile,
    #[error("its credential does not open: {0}")]
    Credential(#[from] CredentialError),
    #[error("the operator does not allow the GitLab instance {0}")]
    NotAllowed(String),
    #[error("a GitHub App connection has no app id")]
    NoApp,
    #[error(transparent)]
    Github(#[from] GithubError),
    #[error(transparent)]
    Gitlab(#[from] TransportError),
}

enum Adapter {
    Github(Box<GithubForge>),
    Gitlab(GitlabForge),
}

/// An adapter, kept as long as its connection has the credential it was built from.
#[derive(Clone)]
struct Connected {
    ciphertext: Vec<u8>,
    /// `None` when the connection serves nothing, reported once.
    adapter: Option<Arc<Adapter>>,
}

/// The connections whose forge refused a call, whose credential is then checked before its turn.
#[derive(Debug, Clone, Default)]
pub struct Refusals(Arc<Mutex<BTreeSet<Uuid>>>);

impl Refusals {
    fn note<T>(&self, connection: Uuid, answer: &PortResult<T>) {
        if matches!(answer, Err(PortError::Denied(_))) {
            self.add(connection);
        }
    }

    pub fn add(&self, connection: Uuid) {
        let mut refused = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        refused.insert(connection);
    }

    /// Those noted since the last call.
    pub fn take(&self) -> Vec<Uuid> {
        let mut refused = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *refused).into_iter().collect()
    }
}

/// The connection a repository is read or written through, and the workspace it belongs to.
#[derive(Clone)]
struct Route {
    workspace: Uuid,
    connection: Uuid,
    /// `None` when the connection does not serve.
    adapter: Option<Arc<Adapter>>,
}

#[derive(Clone, Default)]
struct Routes {
    connected: BTreeMap<Uuid, Connected>,
    managed: BTreeMap<RepoRef, Route>,
    /// What each workspace only reads, which several may.
    context: BTreeMap<(Uuid, RepoRef), Route>,
}

/// The forges behind their ports, as the attached repositories reach them.
#[derive(Clone)]
pub struct Forges {
    database: Database,
    /// `None` without `[model_providers] private_key_file`: no credential opens.
    keyring: Option<Keyring>,
    hosts: AllowedHosts,
    refusals: Refusals,
    routes: Arc<RwLock<Routes>>,
}

impl Forges {
    pub fn new(
        database: Database,
        keyring: Option<Keyring>,
        hosts: AllowedHosts,
        refusals: Refusals,
    ) -> Self {
        Self {
            database,
            keyring,
            hosts,
            refusals,
            routes: Arc::default(),
        }
    }

    /// Reads which repositories the workspaces hold and through which connections, and routes
    /// every later call accordingly.
    ///
    /// # Errors
    ///
    /// The database's: the earlier routes stay.
    pub async fn refresh(&self) -> PortResult<Vec<Holding>> {
        let (routes, holdings) = self.current().await?;
        *self.routes.write().unwrap_or_else(PoisonError::into_inner) = routes;
        Ok(holdings)
    }

    /// The forges as the repositories are attached now, which no later refresh routes again: what
    /// starts with the credentials of one workspace ends with them.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn pinned(&self) -> PortResult<Self> {
        let (routes, _) = self.current().await?;
        *self.routes.write().unwrap_or_else(PoisonError::into_inner) = routes.clone();
        Ok(Self {
            routes: Arc::new(RwLock::new(routes)),
            ..self.clone()
        })
    }

    async fn current(&self) -> PortResult<(Routes, Vec<Holding>)> {
        let connections = self.database.connections().serving().await.map_err(port)?;
        let holdings = self
            .database
            .repositories()
            .holdings()
            .await
            .map_err(port)?;
        let known = self.read(|routes| routes.connected.clone());
        let mut routes = Routes::default();
        let mut owners = BTreeMap::new();
        for connection in &connections {
            let connected = known
                .get(&connection.id)
                .filter(|known| known.ciphertext == connection.ciphertext())
                .cloned()
                .unwrap_or_else(|| self.connect(connection));
            owners.insert(connection.id, connection.workspace_id);
            routes.connected.insert(connection.id, connected);
        }
        for holding in &holdings {
            let own = owners.get(&holding.connection_id) == Some(&holding.workspace_id);
            let adapter = routes
                .connected
                .get(&holding.connection_id)
                .filter(|_| own && holding.connected)
                .and_then(|connected| connected.adapter.clone());
            let route = Route {
                workspace: holding.workspace_id,
                connection: holding.connection_id,
                adapter,
            };
            match holding.usage {
                Usage::Managed => {
                    routes.managed.insert(holding.repo.clone(), route);
                }
                Usage::Context => {
                    let key = (holding.workspace_id, holding.repo.clone());
                    routes.context.insert(key, route);
                }
            }
        }
        debug!(
            connections = routes.connected.len(),
            managed = routes.managed.len(),
            context = routes.context.len(),
            "forge routes read"
        );
        Ok((routes, holdings))
    }

    /// What a run of `workspace` reads of `repo`, through the workspace's own connection.
    pub async fn mirror(&self, workspace: Uuid, repo: &RepoRef) -> PortResult<MirrorSpec> {
        let route = self.read(|routes| {
            let managed = routes.managed.get(repo);
            managed
                .filter(|route| route.workspace == workspace)
                .or_else(|| routes.context.get(&(workspace, repo.clone())))
                .cloned()
        });
        let (connection, adapter) = serving(route, repo)?;
        let read = match &*adapter {
            Adapter::Github(forge) => read(&**forge, repo).await,
            Adapter::Gitlab(forge) => read(forge, repo).await,
        };
        self.refusals.note(connection, &read);
        let (info, remote) = read?;
        Ok(MirrorSpec {
            repo: repo.clone(),
            remote,
            head: info.default_head,
            default_branch: info.default_branch,
            description: info.description,
        })
    }

    fn connect(&self, connection: &Due) -> Connected {
        let adapter = match self.adapter(connection) {
            Ok(adapter) => Some(Arc::new(adapter)),
            Err(error) => {
                warn!(
                    workspace = %connection.workspace_id,
                    connection = %connection.id,
                    %error,
                    "a forge connection serves none of its repositories"
                );
                None
            }
        };
        Connected {
            ciphertext: connection.ciphertext().to_vec(),
            adapter,
        }
    }

    fn adapter(&self, connection: &Due) -> Result<Adapter, ConnectError> {
        if connection.kind == ConnectionKind::GitlabToken && !allows(&self.hosts, &connection.url) {
            return Err(ConnectError::NotAllowed(connection.url.clone()));
        }
        let keyring = self.keyring.as_ref().ok_or(ConnectError::NoKeyFile)?;
        let credential = connection.credential(keyring)?;
        let github = |credential| Ok(Adapter::Github(Box::new(GithubForge::new(credential)?)));
        match connection.kind {
            ConnectionKind::GithubToken => github(Credential::Token(credential)),
            ConnectionKind::GithubApp => github(Credential::App {
                id: connection.app.ok_or(ConnectError::NoApp)?,
                private_key: credential,
            }),
            ConnectionKind::GitlabToken => {
                let forge = ForgeId::at(&connection.url)
                    .ok_or_else(|| ConnectError::NotAllowed(connection.url.clone()))?;
                Ok(Adapter::Gitlab(GitlabForge::new(forge, credential)?))
            }
        }
    }

    fn read<T>(&self, read: impl FnOnce(&Routes) -> T) -> T {
        read(&self.routes.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn managed(&self, repo: &RepoRef) -> PortResult<(Uuid, Arc<Adapter>)> {
        serving(self.read(|routes| routes.managed.get(repo).cloned()), repo)
    }
}

/// The keys the workspaces' credentials open with, when the operator set a private key.
pub fn keyring(providers: &ModelProvidersConfig) -> Result<Option<Keyring>, KeyError> {
    let Some(path) = &providers.private_key_file else {
        info!(
            "no `[model_providers] private_key_file`: no credential opens, so no repository is served"
        );
        return Ok(None);
    };
    let previous = providers
        .previous_private_key_files
        .iter()
        .map(|path| OpeningKey::read(path))
        .collect::<Result<_, _>>()?;
    let legacy = providers
        .legacy_key_file
        .as_deref()
        .map(LegacyKey::read)
        .transpose()?;
    Ok(Some(Keyring::new(
        OpeningKey::read(path)?,
        previous,
        legacy,
    )))
}

/// Whether `hosts` lets a workspace point fournil at `url`.
pub fn allows(hosts: &AllowedHosts, url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url
                .host_str()
                .zip(url.port_or_known_default())
                .is_some_and(|(host, port)| hosts.allows(host, port))
    })
}

fn serving(route: Option<Route>, repo: &RepoRef) -> PortResult<(Uuid, Arc<Adapter>)> {
    let route = route.ok_or_else(|| PortError::Denied(format!("{repo} is not attached")))?;
    let adapter = route.adapter.ok_or_else(|| {
        PortError::Denied(format!("the forge connection of {repo} does not serve"))
    })?;
    Ok((route.connection, adapter))
}

async fn read(
    forge: &(impl Repositories + ChangeRequests),
    repo: &RepoRef,
) -> PortResult<(RepositoryInfo, GitRemote)> {
    Ok((forge.repository(repo).await?, forge.remote(repo).await?))
}

fn port(error: impl std::error::Error + Send + Sync + 'static) -> PortError {
    PortError::Transient(Box::new(error))
}

/// Calls `$call` on the adapter `$repo` is managed through, whichever kind it is.
macro_rules! route {
    ($self:ident, $repo:expr, |$adapter:ident| $call:expr) => {{
        let (connection, adapter) = $self.managed($repo)?;
        let answer = match &*adapter {
            Adapter::Github($adapter) => $call.await,
            Adapter::Gitlab($adapter) => $call.await,
        };
        $self.refusals.note(connection, &answer);
        answer
    }};
}

impl puller::Holdings for Forges {
    async fn managed(&self) -> PortResult<Vec<puller::Managed>> {
        let holdings = self.refresh().await?;
        Ok(holdings
            .into_iter()
            .filter(|holding| holding.usage == Usage::Managed)
            .map(|holding| puller::Managed {
                repo: holding.repo,
                workspace: holding.workspace_id,
                connection: holding.connection_id,
            })
            .collect())
    }
}

impl Holders for Forges {
    fn holder(&self, repo: &RepoRef) -> PortResult<Uuid> {
        self.read(|routes| routes.managed.get(repo).map(|route| route.workspace))
            .ok_or_else(|| PortError::Denied(format!("no workspace manages {repo}")))
    }
}

impl Tickets for Forges {
    async fn tracked_issues(&self, repo: &RepoRef) -> PortResult<Vec<Issue>> {
        route!(self, repo, |f| f.tracked_issues(repo))
    }

    async fn dependency(&self, target: &TicketId) -> PortResult<DependencyStatus> {
        route!(self, &target.repo, |f| f.dependency(target))
    }

    async fn set_state(&self, ticket: &TicketId, state: TicketState) -> PortResult<()> {
        route!(self, &ticket.repo, |f| f.set_state(ticket, state))
    }

    async fn comment(&self, ticket: &TicketId, body: &str) -> PortResult<Comment> {
        route!(self, &ticket.repo, |f| f.comment(ticket, body))
    }

    async fn comments(
        &self,
        ticket: &TicketId,
        since: Option<jiff::Timestamp>,
    ) -> PortResult<Vec<Comment>> {
        route!(self, &ticket.repo, |f| f.comments(ticket, since))
    }

    async fn close(&self, ticket: &TicketId) -> PortResult<()> {
        route!(self, &ticket.repo, |f| f.close(ticket))
    }

    async fn create(&self, draft: &TicketDraft) -> PortResult<TicketId> {
        route!(self, &draft.repo, |f| f.create(draft))
    }
}

impl ChangeRequests for Forges {
    async fn remote(&self, repo: &RepoRef) -> PortResult<GitRemote> {
        route!(self, repo, |f| f.remote(repo))
    }

    async fn pull_request(&self, ticket: &TicketId) -> PortResult<Option<PullRequest>> {
        route!(self, &ticket.repo, |f| f.pull_request(ticket))
    }

    async fn open_pull_request(
        &self,
        ticket: &TicketId,
        draft: &PullRequestDraft,
    ) -> PortResult<PullRequest> {
        route!(self, &ticket.repo, |f| f.open_pull_request(ticket, draft))
    }

    async fn ci_failures(&self, pull_request: &PullRequestId) -> PortResult<Vec<CiFailure>> {
        route!(self, &pull_request.repo, |f| f.ci_failures(pull_request))
    }

    async fn rerun_ci(&self, pull_request: &PullRequestId) -> PortResult<()> {
        route!(self, &pull_request.repo, |f| f.rerun_ci(pull_request))
    }

    async fn post_verdict(
        &self,
        pull_request: &PullRequestId,
        review: &RunId,
        verdict: &Verdict,
    ) -> PortResult<()> {
        route!(self, &pull_request.repo, |f| f.post_verdict(
            pull_request,
            review,
            verdict
        ))
    }

    async fn enable_auto_merge(
        &self,
        pull_request: &PullRequestId,
        head: &CommitId,
    ) -> PortResult<()> {
        route!(self, &pull_request.repo, |f| f
            .enable_auto_merge(pull_request, head))
    }

    async fn disable_auto_merge(&self, pull_request: &PullRequestId) -> PortResult<bool> {
        route!(self, &pull_request.repo, |f| f
            .disable_auto_merge(pull_request))
    }
}

impl Repositories for Forges {
    async fn repository(&self, repo: &RepoRef) -> PortResult<RepositoryInfo> {
        route!(self, repo, |f| f.repository(repo))
    }
}
