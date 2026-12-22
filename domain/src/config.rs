use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::repo::{ForgeDirectory, ForgeId, ForgeKind, RepoPattern, RepoRef};

/// What fournil may do, set by the operator and out of reach of any repository. Credentials
/// are files, never values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OperatorConfig {
    pub forges: BTreeMap<ForgeId, ForgeConfig>,
    pub projects: Vec<ProjectConfig>,
    #[serde(default)]
    pub engines: Engines,
    #[serde(default)]
    pub runner: RunnerConfig,
    #[serde(default)]
    pub timing: Timing,
    #[serde(default)]
    pub webhooks: Vec<Webhook>,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub model_providers: ModelProvidersConfig,
    /// The hosts a workspace may point fournil at: an OpenAI-compatible provider, a GitLab
    /// instance. Empty, none.
    #[serde(default)]
    pub allowed_hosts: AllowedHosts,
    /// Holds the artifact store, the event log and the workspaces.
    pub state_dir: PathBuf,
    pub database: DatabaseConfig,
}

/// The PostgreSQL database fournil keeps its own records in, and locks the instance on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DatabaseConfig {
    /// `postgres://<user>@<host>:<port>/<database>`, with libpq's query parameters such as
    /// `sslmode`, and never a password. The user owns the schema: only `fournil migrate`
    /// connects as it.
    pub url: String,
    /// The owner's password, when the server asks for one.
    #[serde(default)]
    pub password_file: Option<PathBuf>,
    /// The role each component connects as, to the server and database of `url`.
    #[serde(default)]
    #[cfg_attr(test, schemars(with = "BTreeMap<String, RoleConfig>"))]
    pub roles: BTreeMap<Component, RoleConfig>,
}

impl DatabaseConfig {
    /// The role `component` connects as: the one `roles` sets, `fournil_<component>` with no
    /// password otherwise.
    #[must_use]
    pub fn role(&self, component: Component) -> Role {
        let configured = self.roles.get(&component);
        Role {
            user: configured
                .and_then(|role| role.user.clone())
                .unwrap_or_else(|| format!("fournil_{component}")),
            password_file: configured.and_then(|role| role.password_file.clone()),
        }
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let mut users = BTreeSet::new();
        for component in Component::ALL {
            let Role { user, .. } = self.role(component);
            if !is_role_name(&user) {
                return Err(ConfigError::RoleName(user));
            }
            if !users.insert(user.clone()) {
                return Err(ConfigError::SharedRole(user));
            }
        }
        Ok(())
    }
}

/// A component's role, its defaults applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub user: String,
    pub password_file: Option<PathBuf>,
}

/// A unit of fournil that runs as a process of its own, or as a role of a process that
/// groups several, with a database role of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Component {
    Puller,
    Scheduler,
    Publisher,
    Runner,
    Broker,
    Gateway,
    Ui,
}

impl Component {
    pub const ALL: [Self; 7] = [
        Self::Puller,
        Self::Scheduler,
        Self::Publisher,
        Self::Runner,
        Self::Broker,
        Self::Gateway,
        Self::Ui,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Puller => "puller",
            Self::Scheduler => "scheduler",
            Self::Publisher => "publisher",
            Self::Runner => "runner",
            Self::Broker => "broker",
            Self::Gateway => "gateway",
            Self::Ui => "ui",
        }
    }
}

impl std::fmt::Display for Component {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// The PostgreSQL role a component connects as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RoleConfig {
    /// Lowercase letters, digits and `_`, from a letter or `_`; `fournil_<component>` when
    /// unset.
    #[serde(default)]
    pub user: Option<String>,
    /// The role's password, which the component connects with and `fournil migrate` sets.
    #[serde(default)]
    pub password_file: Option<PathBuf>,
}

/// A name PostgreSQL takes unquoted, which fournil quotes anyway: at most 63 bytes.
fn is_role_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && name.len() <= 63
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ForgeConfig {
    Github {
        #[serde(default = "github_url")]
        url: String,
        #[serde(default = "github_api_url")]
        api_url: String,
        app_id: u64,
        private_key_file: PathBuf,
    },
    Gitlab {
        url: String,
        token_file: PathBuf,
    },
}

fn github_url() -> String {
    "https://github.com".to_owned()
}

fn github_api_url() -> String {
    "https://api.github.com".to_owned()
}

impl ForgeConfig {
    #[must_use]
    pub fn kind(&self) -> ForgeKind {
        match self {
            Self::Github { .. } => ForgeKind::Github,
            Self::Gitlab { .. } => ForgeKind::Gitlab,
        }
    }

    /// Where the forge serves its web pages, issue URLs included.
    #[must_use]
    pub fn web_url(&self) -> &str {
        match self {
            Self::Github { url, .. } | Self::Gitlab { url, .. } => url,
        }
    }
}

/// Repositories fournil manages together, and the repositories their agents may read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    pub name: String,
    pub repositories: Vec<RepositoryConfig>,
    /// Repositories mirrored read-only for the agents, never worked on: listed, or by pattern
    /// over what the operator's credential sees.
    #[serde(default)]
    pub context: Vec<RepoPattern>,
    /// Whether the author runs of the project share facts through the broker.
    #[serde(default)]
    pub broker: bool,
}

impl ProjectConfig {
    /// Whether fournil works on `repo` in this project: the only place a dependency may point.
    #[must_use]
    pub fn manages(&self, repo: &RepoRef) -> bool {
        self.repositories.iter().any(|r| r.repo() == *repo)
    }

    /// Whether an agent of this project reads `repo`: a managed repository or its context.
    #[must_use]
    pub fn reads(&self, repo: &RepoRef) -> bool {
        self.manages(repo) || self.context.iter().any(|p| p.matches(repo))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RepositoryConfig {
    pub forge: ForgeId,
    pub path: String,
    /// How many tickets of the repository run at once.
    #[serde(default = "one")]
    pub concurrency: NonZeroU32,
    #[serde(default)]
    pub auto_merge: bool,
    #[serde(default)]
    pub auto_release: AutoRelease,
    /// When set, only the issues of these accounts become tickets.
    #[serde(default)]
    pub allowed_authors: Option<Vec<String>>,
    /// Globs on top of [`DEFAULT_SENSITIVE_PATHS`].
    #[serde(default)]
    pub sensitive_paths: Vec<String>,
    /// Above this many changed lines, auto-merge is off for the pull request.
    #[serde(default = "max_diff_lines")]
    pub max_diff_lines: u32,
}

/// The paths through which an agent could widen its own power or get around the gates.
/// Touching one turns auto-merge off for the pull request.
pub const DEFAULT_SENSITIVE_PATHS: &[&str] = &[
    ".github/workflows/**",
    ".github/actions/**",
    ".gitlab-ci.yml",
    ".gitlab/ci/**",
    "**/CODEOWNERS",
    "**/Cargo.toml",
    "**/Cargo.lock",
    "**/package.json",
    "**/package-lock.json",
    "**/pnpm-lock.yaml",
    "**/yarn.lock",
    "**/pyproject.toml",
    "**/uv.lock",
    "**/requirements*.txt",
    "**/go.mod",
    "**/go.sum",
    "**/.claude/**",
    "**/CLAUDE.md",
    "**/.agents/**",
    "**/.pi/**",
    "**/AGENTS.md",
    "mise.toml",
    "mise.lock",
];

impl RepositoryConfig {
    #[must_use]
    pub fn repo(&self) -> RepoRef {
        RepoRef {
            forge: self.forge.clone(),
            path: self.path.clone(),
        }
    }

    pub fn sensitive_paths(&self) -> impl Iterator<Item = &str> {
        DEFAULT_SENSITIVE_PATHS
            .iter()
            .copied()
            .chain(self.sensitive_paths.iter().map(String::as_str))
    }

    /// The changed `files` that match one of the repository's sensitive paths.
    pub fn sensitive_files<'a>(&self, files: &'a [String]) -> Vec<&'a str> {
        files
            .iter()
            .map(String::as_str)
            .filter(|file| self.sensitive_paths().any(|glob| glob_matches(glob, file)))
            .collect()
    }
}

/// `**` stands for any number of directories, none included, and `*` for any part of a name.
/// A trailing `/**` matches what is inside the directory, not a file of that name.
fn glob_matches(glob: &str, path: &str) -> bool {
    let glob: Vec<_> = glob.split('/').collect();
    let path: Vec<_> = path.split('/').collect();
    segments_match(&glob, &path)
}

fn segments_match(glob: &[&str], path: &[&str]) -> bool {
    match (glob.split_first(), path.split_first()) {
        (None, None) => true,
        (Some((&"**", [])), _) => !path.is_empty(),
        (Some((&"**", rest)), _) => {
            segments_match(rest, path) || (!path.is_empty() && segments_match(glob, &path[1..]))
        }
        (Some((pattern, glob_rest)), Some((name, path_rest))) => {
            name_matches(pattern.as_bytes(), name.as_bytes())
                && segments_match(glob_rest, path_rest)
        }
        _ => false,
    }
}

fn name_matches(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|skip| name_matches(rest, &name[skip..])),
        Some((c, rest)) => name.first() == Some(c) && name_matches(rest, &name[1..]),
    }
}

fn one() -> NonZeroU32 {
    NonZeroU32::MIN
}

fn max_diff_lines() -> u32 {
    1000
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} names the forge `{1}`, which `forges` does not define")]
    UnknownForge(String, ForgeId),
    #[error("the project `{0}` is defined twice")]
    DuplicateProject(String),
    #[error("the project `{0}` has no repository")]
    EmptyProject(String),
    #[error("{0} belongs to more than one project")]
    SharedRepository(RepoRef),
    #[error("the login provider `{0}` is defined twice")]
    DuplicateLoginProvider(String),
    #[error("the login provider `{id}`: {reason}")]
    LoginProvider { id: String, reason: &'static str },
    #[error("`{0}` in `auth.email_allowlist` is neither an email address nor `@` and a domain")]
    EmailPattern(String),
    #[error(
        "the project `{0}` turns the broker on, and the runs cannot reach it: set the runner's \
         `broker`, `runner.kubernetes.broker` or `runner.docker.broker`"
    )]
    UnreachableBroker(String),
    #[error(
        "`runner.kubernetes.broker` needs fournil in the cluster, where a NetworkPolicy guards \
         it: drop `runner.kubernetes.kubeconfig`"
    )]
    BrokerOutsideTheCluster,
    #[error("`{0}` in `allowed_hosts` is not `host` or `host:port`, with at most a leading `*.`")]
    AllowedHost(String),
    #[error("`runner.kubernetes` and `runner.docker` are both set: pick one runner")]
    TwoRunners,
    #[error(
        "`runner.docker.instance` is `{0}`: lowercase letters, digits and dashes only, from a \
         letter or a digit"
    )]
    InstanceName(String),
    #[error(
        "`{0}` in `database.roles` is no role name: lowercase letters, digits and `_`, from a \
         letter or `_`, 63 at most"
    )]
    RoleName(String),
    #[error("two components of `database.roles` connect as `{0}`: give each a role of its own")]
    SharedRole(String),
}

impl OperatorConfig {
    /// Checks what serde cannot: every forge named exists, and every repository belongs to
    /// one project only.
    ///
    /// # Errors
    ///
    /// The first inconsistency found.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut names = BTreeSet::new();
        let mut repos = BTreeSet::new();
        for project in &self.projects {
            if !names.insert(project.name.as_str()) {
                return Err(ConfigError::DuplicateProject(project.name.clone()));
            }
            if project.repositories.is_empty() {
                return Err(ConfigError::EmptyProject(project.name.clone()));
            }
            for repo in &project.repositories {
                self.check_forge(&repo.forge, || repo.repo().to_string())?;
                if !repos.insert(repo.repo()) {
                    return Err(ConfigError::SharedRepository(repo.repo()));
                }
            }
            for pattern in &project.context {
                self.check_forge(&pattern.forge, || {
                    format!("the context of `{}`", project.name)
                })?;
            }
            if project.broker && !self.runner.reaches_broker() {
                return Err(ConfigError::UnreachableBroker(project.name.clone()));
            }
        }
        if self.runner.kubernetes.is_some() && self.runner.docker.is_some() {
            return Err(ConfigError::TwoRunners);
        }
        if let Some(docker) = &self.runner.docker {
            docker.validate()?;
        }
        if self
            .runner
            .kubernetes
            .as_ref()
            .is_some_and(|k| k.broker.is_some() && k.kubeconfig.is_some())
        {
            return Err(ConfigError::BrokerOutsideTheCluster);
        }
        self.database.validate()?;
        self.allowed_hosts.validate()?;
        self.auth.validate()
    }

    fn check_forge(&self, forge: &ForgeId, what: impl Fn() -> String) -> Result<(), ConfigError> {
        if self.forges.contains_key(forge) {
            Ok(())
        } else {
            Err(ConfigError::UnknownForge(what(), forge.clone()))
        }
    }

    /// The project that manages `repo`.
    #[must_use]
    pub fn project_of(&self, repo: &RepoRef) -> Option<&ProjectConfig> {
        self.projects.iter().find(|p| p.manages(repo))
    }

    #[must_use]
    pub fn repository(&self, repo: &RepoRef) -> Option<&RepositoryConfig> {
        self.projects
            .iter()
            .flat_map(|p| &p.repositories)
            .find(|r| r.repo() == *repo)
    }

    #[must_use]
    pub fn forge_directory(&self) -> ForgeDirectory {
        self.forges
            .iter()
            .fold(ForgeDirectory::default(), |directory, (id, forge)| {
                directory.with(id, forge.kind(), forge.web_url())
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AutoRelease {
    #[serde(default)]
    pub enabled: bool,
    /// How long a milestone stays complete before fournil closes it.
    #[serde(default = "release_grace", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub grace: Duration,
}

fn release_grace() -> Duration {
    Duration::from_hours(1)
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Engines {
    #[serde(default)]
    pub pi: PiConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PiConfig {
    /// The variables of fournil's environment the engine receives, such as a proxy's. It gets
    /// no other. A run's model credential comes from its workspace's provider, never from here.
    #[serde(default)]
    pub pass_env: Vec<String>,
}

/// What every runner shares: the agents' commits and variables, and how long they have to stop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RunnerConfig {
    /// Variables every run gets, over all those fournil sets.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Who the agents' commits are from.
    #[serde(default)]
    pub identity: GitIdentity,
    /// How long an engine asked to stop has before it is killed.
    #[serde(default = "stop_grace", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub stop_grace: Duration,
    /// The local runner, which runs the agents as processes of fournil's own host.
    #[serde(default)]
    pub local: LocalRunnerSettings,
    /// Starts each run in a Kubernetes pod of its own instead of a process of fournil's user.
    #[serde(default)]
    pub kubernetes: Option<KubernetesConfig>,
    /// Starts each run in a container of its own, on one Docker or Podman host, instead of a
    /// process of fournil's user.
    #[serde(default)]
    pub docker: Option<DockerConfig>,
}

impl RunnerConfig {
    /// Where the broker listens for the runs, when they run apart from fournil's host.
    #[must_use]
    pub fn broker(&self) -> Option<&Endpoint> {
        let kubernetes = self.kubernetes.as_ref().and_then(|k| k.broker.as_ref());
        kubernetes.or_else(|| self.docker.as_ref().and_then(|d| d.broker.as_ref()))
    }

    /// Whether the runs reach a broker on fournil's loopback, or where the runner says.
    fn reaches_broker(&self) -> bool {
        (self.kubernetes.is_none() && self.docker.is_none()) || self.broker().is_some()
    }
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            env: BTreeMap::new(),
            identity: GitIdentity::default(),
            stop_grace: stop_grace(),
            local: LocalRunnerSettings::default(),
            kubernetes: None,
            docker: None,
        }
    }
}

/// What only the local runner needs: the programs and the home it starts runs from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LocalRunnerSettings {
    /// The directory each run's home starts as a copy of, the agents' own dotfiles; an empty
    /// home when unset. The home of the account fournil runs as is never the agent's.
    #[serde(default)]
    pub home: Option<PathBuf>,
    #[serde(default = "git_program")]
    pub git: PathBuf,
    #[serde(default = "mise_program")]
    pub mise: PathBuf,
    #[serde(default)]
    pub pi: LocalPi,
}

impl Default for LocalRunnerSettings {
    fn default() -> Self {
        Self {
            home: None,
            git: git_program(),
            mise: mise_program(),
            pi: LocalPi::default(),
        }
    }
}

/// pi as the local runner finds it on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LocalPi {
    /// pi's binary. A bare name is looked up on the `PATH` when fournil starts, and every run
    /// launches the absolute path found. A launcher that reads its own configuration from
    /// `HOME`, a version manager's shim for one, fails under a run's empty home: name the
    /// binary it launches instead.
    #[serde(default = "pi_program")]
    pub program: PathBuf,
}

impl Default for LocalPi {
    fn default() -> Self {
        Self {
            program: pi_program(),
        }
    }
}

fn pi_program() -> PathBuf {
    PathBuf::from("pi")
}

/// The cluster the runs' pods start in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct KubernetesConfig {
    /// The cluster's kubeconfig, its current context used; the cluster fournil runs in when
    /// unset.
    #[serde(default)]
    pub kubeconfig: Option<PathBuf>,
    /// The namespace of the run pods, which holds nothing else.
    #[serde(default = "runs_namespace")]
    pub namespace: String,
    /// The image the run pods start from, with the engine and git.
    pub image: String,
    /// The `RuntimeClass` the run pods run with, a sandboxing runtime such as gVisor's.
    #[serde(default)]
    pub runtime_class: Option<String>,
    /// The resources each run pod requests, as Kubernetes quantities.
    #[serde(default)]
    pub requests: BTreeMap<String, String>,
    #[serde(default)]
    pub limits: BTreeMap<String, String>,
    /// The most disk a run's files may take, as a Kubernetes quantity.
    #[serde(default)]
    pub storage: Option<String>,
    /// How long a run pod may take to start, its image pulled.
    #[serde(default = "start_timeout", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub start_timeout: Duration,
    /// How long a run pod may live: the cluster kills it past that, whatever fournil does.
    #[serde(default = "pod_deadline", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub deadline: Duration,
    /// Where the broker listens for the run pods, when a project turns it on. fournil must run
    /// in the cluster, where a `NetworkPolicy` admits the run pods alone to it.
    #[serde(default)]
    pub broker: Option<Endpoint>,
    /// The `fournil gateway` the run pods reach their model through.
    pub gateway: GatewayControl,
}

/// How fournil drives the model gateway of the run pods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GatewayControl {
    /// The URL of its control API, such as a Service's: `http://fournil-gateway.fournil.svc:7081`.
    pub url: String,
    /// The file holding the token it admits fournil with, as `fournil gateway` reads it.
    pub token_file: PathBuf,
}

/// Where a server of fournil's listens for the runs, and the URL they reach it at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    /// The address the server binds, such as `0.0.0.0:7070`.
    pub listen: SocketAddr,
    /// The URL the runs reach it at, such as a Service's: `http://fournil-broker.fournil.svc:7070`.
    pub url: String,
}

/// The Docker or Podman host the runs' containers start on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DockerConfig {
    /// The Unix socket of the engine's API: a rootless Docker's or Podman's, preferably.
    #[serde(default = "docker_socket")]
    pub socket: PathBuf,
    /// The name of this instance of fournil on the host, which labels its containers: it
    /// removes those its previous run left, and no other's.
    #[serde(default = "docker_instance")]
    pub instance: String,
    /// The network of the run containers, which the operator creates and filters.
    #[serde(default = "runs_network")]
    pub network: String,
    /// The image the run containers start from, with the engine and git.
    pub image: String,
    /// The OCI runtime the run containers run with, a sandboxing one such as gVisor's `runsc`.
    #[serde(default)]
    pub runtime: Option<String>,
    /// The most memory a run container may use, its `/tmp` included: bytes, or a number and
    /// `k`, `m` or `g`.
    #[serde(default = "docker_memory", with = "byte_size")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub memory: u64,
    /// The CPU a run container may use, in CPUs, such as `1.5`.
    #[serde(default = "docker_cpus", with = "nano_cpus")]
    #[cfg_attr(test, schemars(with = "f64"))]
    pub cpus: u64,
    /// The most processes a run container may hold.
    #[serde(default = "docker_pids")]
    pub pids: u32,
    /// How long a run container may live: it ends past that, whatever fournil does.
    #[serde(default = "pod_deadline", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub deadline: Duration,
    /// Where the broker listens for the run containers, when a project turns it on: an
    /// address of the host on the runs' network, which its firewall lets them reach.
    #[serde(default)]
    pub broker: Option<Endpoint>,
    /// Where the model gateway listens for the run containers: an address of the host on the
    /// runs' network, which its firewall lets them reach.
    pub gateway: Endpoint,
}

impl DockerConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        let instance = &self.instance;
        let valid = instance
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && instance
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        if valid {
            Ok(())
        } else {
            Err(ConfigError::InstanceName(instance.clone()))
        }
    }
}

fn docker_socket() -> PathBuf {
    PathBuf::from("/var/run/docker.sock")
}

fn docker_instance() -> String {
    "fournil".to_owned()
}

fn runs_network() -> String {
    "fournil-runs".to_owned()
}

fn docker_memory() -> u64 {
    4 << 30
}

fn docker_cpus() -> u64 {
    2_000_000_000
}

fn docker_pids() -> u32 {
    4096
}

/// A size in bytes, written as a number of bytes or as a string such as `512m` or `4g`.
mod byte_size {
    use serde::{Deserialize, Deserializer, Serializer, de};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Written {
        Bytes(u64),
        Text(String),
    }

    pub fn parse(text: &str) -> Option<u64> {
        let text = text.trim().to_ascii_lowercase();
        let text = text.strip_suffix('b').unwrap_or(&text);
        let (number, shift) = match text.chars().last()? {
            'k' => (&text[..text.len() - 1], 10),
            'm' => (&text[..text.len() - 1], 20),
            'g' => (&text[..text.len() - 1], 30),
            _ => (text, 0),
        };
        number.parse::<u64>().ok()?.checked_mul(1 << shift)
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde's `with` passes the field by reference"
    )]
    pub fn serialize<S: Serializer>(bytes: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(*bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        match Written::deserialize(deserializer)? {
            Written::Bytes(bytes) => Ok(bytes),
            Written::Text(text) => parse(&text).ok_or_else(|| {
                de::Error::custom(format!("`{text}` is no size: write `512m` or `4g`"))
            }),
        }
    }
}

/// A share of CPUs, written in CPUs and kept in billionths of a CPU.
mod nano_cpus {
    use serde::{Deserialize, Deserializer, Serializer, de};

    const NANOS: f64 = 1e9;

    #[allow(
        clippy::cast_precision_loss,
        clippy::trivially_copy_pass_by_ref,
        reason = "a CPU share has far fewer digits than an f64 holds, and serde's `with` passes \
                  the field by reference"
    )]
    pub fn serialize<S: Serializer>(nanos: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(*nanos as f64 / NANOS)
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is checked positive and finite, and rounded, first"
    )]
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        let cpus = f64::deserialize(deserializer)?;
        if !cpus.is_finite() || cpus <= 0.0 || cpus > 1e6 {
            return Err(de::Error::custom(format!("`{cpus}` is no share of CPUs")));
        }
        Ok((cpus * NANOS).round() as u64)
    }
}

fn runs_namespace() -> String {
    "fournil-runs".to_owned()
}

fn start_timeout() -> Duration {
    Duration::from_mins(5)
}

fn pod_deadline() -> Duration {
    Duration::from_hours(24)
}

fn git_program() -> PathBuf {
    PathBuf::from("git")
}

fn mise_program() -> PathBuf {
    PathBuf::from("mise")
}

fn stop_grace() -> Duration {
    Duration::from_secs(10)
}

/// Who the commits made in a workspace are from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GitIdentity {
    pub name: String,
    pub email: String,
}

impl Default for GitIdentity {
    fn default() -> Self {
        Self {
            name: "fournil".to_owned(),
            email: "fournil@localhost".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Timing {
    #[serde(default = "poll_interval", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub poll_interval: Duration,
    /// How long CI may stay pending before the ticket needs a human.
    #[serde(default = "ci_timeout", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub ci_timeout: Duration,
    /// How often an unanswered question is recalled.
    #[serde(default = "reminder_interval", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub reminder_interval: Duration,
    /// Closes an issue whose question stays unanswered this long; never when unset.
    #[serde(default, with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub close_unanswered_after: Option<Duration>,
    /// How long a ticket stays blocked on another repository's milestone that is not active
    /// yet before `MilestoneStuck` is sent.
    #[serde(default = "stuck_after", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub stuck_after: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll_interval: poll_interval(),
            ci_timeout: ci_timeout(),
            reminder_interval: reminder_interval(),
            close_unanswered_after: None,
            stuck_after: stuck_after(),
        }
    }
}

fn poll_interval() -> Duration {
    Duration::from_mins(1)
}

fn ci_timeout() -> Duration {
    Duration::from_hours(1)
}

fn reminder_interval() -> Duration {
    Duration::from_hours(24)
}

fn stuck_after() -> Duration {
    Duration::from_hours(7 * 24)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    Slack,
    Discord,
    Teams,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Webhook {
    pub kind: ChatKind,
    /// A webhook URL grants posting: it is read from a file like any credential.
    pub url_file: PathBuf,
}

/// The workspaces' model providers and forge connections: the keys their credentials are sealed
/// with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ModelProvidersConfig {
    /// The X25519 public key credentials are sealed to, in PEM, which `fournil ui` reads.
    /// Without it, no model provider or forge connection can be created or changed.
    #[serde(default)]
    pub public_key_file: Option<PathBuf>,
    /// The X25519 private key of `public_key_file`, in PEM (PKCS#8), which `fournil standalone`
    /// reads: the only key that opens the credentials. Without it, no run starts on a provider
    /// with a credential, and no forge connection is checked again.
    #[serde(default)]
    pub private_key_file: Option<PathBuf>,
    /// The private keys of the pairs `private_key_file` replaces: `fournil standalone` seals again to
    /// the current public key what they open.
    #[serde(default)]
    pub previous_private_key_files: Vec<PathBuf>,
    /// A symmetric key of 32 bytes or more, read as they are, that credentials may be sealed
    /// under with AES-256-GCM: `fournil standalone` seals again to the public key what it opens.
    #[serde(default)]
    pub legacy_key_file: Option<PathBuf>,
}

/// The hosts a URL a workspace gives may point at, over `https` only: `host` for its port 443,
/// `host:port` for another, an IPv6 address in brackets, and `*.` in front of a domain for
/// every host under it, at any depth, but not the domain itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct AllowedHosts(pub Vec<String>);

impl AllowedHosts {
    fn validate(&self) -> Result<(), ConfigError> {
        for entry in &self.0 {
            if host_and_port(entry).is_none() {
                return Err(ConfigError::AllowedHost(entry.clone()));
            }
        }
        Ok(())
    }

    /// Whether a URL a workspace gives may point at `host` on `port`.
    #[must_use]
    pub fn allows(&self, host: &str, port: u16) -> bool {
        let host = host.to_ascii_lowercase();
        self.0.iter().any(|entry| {
            host_and_port(entry).is_some_and(|(allowed, allowed_port)| {
                let allowed = allowed.to_ascii_lowercase();
                let matches = match allowed.strip_prefix("*.") {
                    Some(domain) => host
                        .strip_suffix(domain)
                        .and_then(|label| label.strip_suffix('.'))
                        .is_some_and(|label| !label.is_empty() && !label.ends_with('.')),
                    None => allowed == host,
                };
                matches && allowed_port == port
            })
        })
    }
}

/// The host and the port of an entry of `allowed_hosts`, 443 when it names none.
fn host_and_port(entry: &str) -> Option<(&str, u16)> {
    const HTTPS: u16 = 443;
    let (host, port) = if let Some(rest) = entry.strip_prefix('[') {
        let (address, after) = rest.split_once(']')?;
        let host = &entry[..address.len() + 2];
        match after.strip_prefix(':') {
            Some(port) => (host, port.parse().ok()?),
            None if after.is_empty() => (host, HTTPS),
            None => return None,
        }
    } else {
        match entry.split_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (entry, HTTPS),
        }
    };
    let name = host.strip_prefix("*.").unwrap_or(host);
    let shaped = !name.is_empty()
        && !name.starts_with('.')
        && (name.len() == host.len() || !name.starts_with('['))
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':'));
    (shaped && port != 0).then_some((host, port))
}

/// Who signs in to `fournil ui`, and how. Local accounts need nothing here: an instance admin
/// invites them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    /// The instance's first admin, written to the database at every start of `fournil ui`.
    #[serde(default)]
    pub super_admin: Option<SuperAdmin>,
    /// Where people sign in besides their email and password. None by default.
    #[serde(default)]
    pub login_providers: Vec<LoginProvider>,
    /// The emails a first sign-in through a login provider may create an account for: an
    /// address, or `@` and a domain for every address there. Empty, nobody signs up that way.
    #[serde(default)]
    pub email_allowlist: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SuperAdmin {
    pub email: String,
    /// Its password: the file wins over any change made from the UI.
    pub password_file: PathBuf,
}

/// An OAuth client fournil signs people in with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LoginProvider {
    /// In its URLs, `/auth/<id>/login`, and in each identity it links: never renamed.
    pub id: String,
    pub kind: LoginProviderKind,
    /// What the login page shows; the kind's name by default.
    #[serde(default)]
    pub name: Option<String>,
    /// `oidc` only: the issuer, whose `/.well-known/openid-configuration` describes it.
    #[serde(default)]
    pub issuer: Option<String>,
    /// `github` and `gitlab`: the instance, `https://github.com` or `https://gitlab.com` by
    /// default.
    #[serde(default)]
    pub url: Option<String>,
    /// `github` only: its REST API, `https://api.github.com` by default.
    #[serde(default)]
    pub api_url: Option<String>,
    pub client_id: String,
    pub client_secret_file: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LoginProviderKind {
    /// Any `OpenID` Connect provider, found by discovery.
    Oidc,
    /// GitHub's OAuth, through an OAuth App or a GitHub App.
    Github,
    /// GitLab, through its `OpenID` Connect.
    Gitlab,
}

impl AuthConfig {
    /// # Errors
    ///
    /// A provider id used twice or that is no lowercase slug, an issuer or URL that does not
    /// fit the provider's kind, an allowlist entry that is no email or domain.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut ids = BTreeSet::new();
        for provider in &self.login_providers {
            if !ids.insert(provider.id.as_str()) {
                return Err(ConfigError::DuplicateLoginProvider(provider.id.clone()));
            }
            provider.validate()?;
        }
        for pattern in &self.email_allowlist {
            let (local, domain) = pattern
                .split_once('@')
                .ok_or_else(|| ConfigError::EmailPattern(pattern.clone()))?;
            if domain.is_empty() || domain.contains('@') || local.contains('*') {
                return Err(ConfigError::EmailPattern(pattern.clone()));
            }
        }
        Ok(())
    }

    /// Whether `email`, verified by a login provider, may create an account.
    #[must_use]
    pub fn allows(&self, email: &str) -> bool {
        let email = email.to_ascii_lowercase();
        let Some((_, domain)) = email.rsplit_once('@') else {
            return false;
        };
        self.email_allowlist.iter().any(|pattern| {
            let pattern = pattern.to_ascii_lowercase();
            match pattern.strip_prefix('@') {
                Some(allowed) => allowed == domain,
                None => pattern == email,
            }
        })
    }
}

impl LoginProvider {
    fn validate(&self) -> Result<(), ConfigError> {
        let refuse = |reason| {
            Err(ConfigError::LoginProvider {
                id: self.id.clone(),
                reason,
            })
        };
        let slug = !self.id.is_empty()
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !slug {
            return refuse("its id must be lowercase letters, digits and `-`");
        }
        let https = |url: &Option<String>| url.as_deref().is_none_or(|u| u.starts_with("https://"));
        match self.kind {
            LoginProviderKind::Oidc if self.issuer.is_none() => refuse("`oidc` needs `issuer`"),
            LoginProviderKind::Oidc if self.url.is_some() || self.api_url.is_some() => {
                refuse("`oidc` takes `issuer`, not `url` or `api_url`")
            }
            LoginProviderKind::Github | LoginProviderKind::Gitlab if self.issuer.is_some() => {
                refuse("only `oidc` takes `issuer`")
            }
            LoginProviderKind::Gitlab if self.api_url.is_some() => {
                refuse("only `github` takes `api_url`")
            }
            _ if !https(&self.issuer) || !https(&self.url) || !https(&self.api_url) => {
                refuse("its URLs must be https://")
            }
            _ => Ok(()),
        }
    }

    /// What the login page calls it.
    #[must_use]
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(match self.kind {
            LoginProviderKind::Oidc => "SSO",
            LoginProviderKind::Github => "GitHub",
            LoginProviderKind::Gitlab => "GitLab",
        })
    }
}

#[cfg(test)]
mod reference;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::DependencyRef;
    use crate::ticket::{IssueNumber, TicketId};

    fn minimal() -> serde_json::Value {
        serde_json::json!({
            "forges": {
                "github": {"kind": "github", "app_id": 1234, "private_key_file": "/run/secrets/app.pem"},
            },
            "projects": [{"name": "shop", "repositories": [{"forge": "github", "path": "acme/shop"}]}],
            "state_dir": "/var/lib/fournil",
            "database": {"url": "postgres://fournil@localhost/fournil"},
        })
    }

    fn two_forges() -> OperatorConfig {
        let mut json = minimal();
        json["forges"]["corp"] = serde_json::json!(
            {"kind": "gitlab", "url": "https://gitlab.corp.example", "token_file": "/run/secrets/gitlab"}
        );
        json["projects"] = serde_json::json!([
            {
                "name": "shop",
                "repositories": [
                    {"forge": "github", "path": "acme/shop"},
                    {"forge": "corp", "path": "platform/auth"},
                ],
                "context": [{"forge": "corp", "path": "platform/libs/**"}],
            },
            {"name": "blog", "repositories": [{"forge": "github", "path": "acme/blog"}]},
        ]);
        serde_json::from_value(json).unwrap()
    }

    fn in_pods(broker: Option<serde_json::Value>) -> OperatorConfig {
        let mut json = minimal();
        json["projects"][0]["broker"] = serde_json::json!(true);
        json["runner"] = serde_json::json!({
            "kubernetes": {
                "image": "registry.example/fournil-run:1",
                "gateway": {
                    "url": "http://fournil-gateway.fournil.svc:7081",
                    "token_file": "/run/secrets/fournil-gateway-token",
                },
            },
        });
        if let Some(broker) = broker {
            json["runner"]["kubernetes"]["broker"] = broker;
        }
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn refuses_a_broker_the_run_pods_cannot_reach() {
        let config = in_pods(None);

        let result = config.validate();

        assert!(matches!(result, Err(ConfigError::UnreachableBroker(p)) if p == "shop"));
    }

    #[test]
    fn accepts_a_broker_on_the_pod_network() {
        let config = in_pods(Some(serde_json::json!({
            "listen": "0.0.0.0:7070",
            "url": "http://fournil-broker.fournil.svc:7070",
        })));

        let result = config.validate();

        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn refuses_a_broker_fournil_serves_from_outside_the_cluster() {
        let mut config = in_pods(Some(serde_json::json!({
            "listen": "0.0.0.0:7070",
            "url": "http://192.0.2.1:7070",
        })));
        config.runner.kubernetes.as_mut().unwrap().kubeconfig = Some("/etc/kubeconfig".into());

        let result = config.validate();

        assert!(matches!(result, Err(ConfigError::BrokerOutsideTheCluster)));
    }

    fn in_containers(docker: &serde_json::Value) -> OperatorConfig {
        let mut docker = docker.clone();
        docker["gateway"] = serde_json::json!({
            "listen": "172.30.0.1:7080",
            "url": "http://172.30.0.1:7080",
        });
        let mut json = minimal();
        json["runner"] = serde_json::json!({ "docker": docker });
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn refuses_run_containers_without_a_gateway() {
        let mut json = minimal();
        json["runner"] = serde_json::json!({"docker": {"image": "fournil-run:1"}});

        let result = serde_json::from_value::<OperatorConfig>(json);

        assert!(
            result.is_err_and(|e| e.to_string().contains("gateway")),
            "a Docker runner without a gateway"
        );
    }

    #[test]
    fn reads_the_container_limits_as_written() {
        let config = in_containers(&serde_json::json!({
            "image": "fournil-run:1",
            "memory": "512m",
            "cpus": 1.5,
        }));

        let docker = config.runner.docker.unwrap();

        assert_eq!((docker.memory, docker.cpus), (512 << 20, 1_500_000_000));
    }

    #[test]
    fn bounds_the_run_containers_by_default() {
        let config = in_containers(&serde_json::json!({"image": "fournil-run:1"}));

        let docker = config.runner.docker.unwrap();

        assert_eq!(
            (
                docker.memory,
                docker.cpus,
                docker.pids,
                docker.network.as_str()
            ),
            (4 << 30, 2_000_000_000, 4096, "fournil-runs")
        );
    }

    #[test]
    fn refuses_a_size_it_cannot_read() {
        let mut json = minimal();
        json["runner"] = serde_json::json!({"docker": {"image": "i", "memory": "4 tons"}});

        let result = serde_json::from_value::<OperatorConfig>(json);

        assert!(result.is_err());
    }

    #[test]
    fn refuses_two_isolated_runners() {
        let mut config = in_containers(&serde_json::json!({"image": "fournil-run:1"}));
        config.runner.kubernetes = in_pods(None).runner.kubernetes;

        let result = config.validate();

        assert!(matches!(result, Err(ConfigError::TwoRunners)), "{result:?}");
    }

    #[test]
    fn refuses_an_instance_name_docker_cannot_carry() {
        let config = in_containers(&serde_json::json!({"image": "i", "instance": "Prod/1"}));

        let result = config.validate();

        assert!(
            matches!(result, Err(ConfigError::InstanceName(_))),
            "{result:?}"
        );
    }

    #[test]
    fn refuses_a_broker_the_run_containers_cannot_reach() {
        let mut config = in_containers(&serde_json::json!({"image": "fournil-run:1"}));
        config.projects[0].broker = true;

        let result = config.validate();

        assert!(
            matches!(result, Err(ConfigError::UnreachableBroker(_))),
            "{result:?}"
        );
    }

    #[test]
    fn starts_the_run_pods_in_their_own_namespace_by_default() {
        let config = in_pods(None);

        let kubernetes = config.runner.kubernetes.unwrap();

        assert_eq!(
            (kubernetes.namespace.as_str(), kubernetes.start_timeout),
            ("fournil-runs", Duration::from_mins(5))
        );
    }

    #[test]
    fn refuses_run_pods_without_a_gateway() {
        let mut json = minimal();
        json["runner"] = serde_json::json!({
            "kubernetes": {"image": "registry.example/fournil-run:1"},
        });

        let result = serde_json::from_value::<OperatorConfig>(json);

        assert!(
            result.is_err_and(|e| e.to_string().contains("gateway")),
            "a Kubernetes runner without a gateway"
        );
    }

    fn provider(kind: &str) -> serde_json::Value {
        serde_json::json!({
            "id": "sso",
            "kind": kind,
            "client_id": "abc",
            "client_secret_file": "/run/secrets/oauth",
        })
    }

    fn with_providers(providers: &serde_json::Value) -> OperatorConfig {
        let mut json = minimal();
        json["auth"] = serde_json::json!({"login_providers": providers});
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn has_no_login_provider_by_default() {
        let config: OperatorConfig = serde_json::from_value(minimal()).unwrap();

        assert_eq!(config.auth.login_providers.len(), 0);
        assert_eq!(config.auth.email_allowlist.len(), 0);
    }

    #[test]
    fn accepts_an_oidc_provider_with_its_issuer() {
        let mut oidc = provider("oidc");
        oidc["issuer"] = "https://sso.example".into();

        let checked = with_providers(&serde_json::json!([oidc])).validate();

        assert_eq!(checked, Ok(()));
    }

    #[test]
    fn refuses_an_oidc_provider_without_its_issuer() {
        let checked = with_providers(&serde_json::json!([provider("oidc")])).validate();

        assert!(matches!(checked, Err(ConfigError::LoginProvider { .. })));
    }

    #[test]
    fn refuses_a_provider_url_over_plain_http() {
        let mut gitlab = provider("gitlab");
        gitlab["url"] = "http://gitlab.corp.example".into();

        let checked = with_providers(&serde_json::json!([gitlab])).validate();

        assert!(matches!(checked, Err(ConfigError::LoginProvider { .. })));
    }

    #[test]
    fn refuses_a_provider_id_that_is_no_slug() {
        let mut github = provider("github");
        github["id"] = "Git Hub".into();

        let checked = with_providers(&serde_json::json!([github])).validate();

        assert!(matches!(checked, Err(ConfigError::LoginProvider { .. })));
    }

    #[test]
    fn refuses_two_providers_with_one_id() {
        let checked =
            with_providers(&serde_json::json!([provider("github"), provider("gitlab")])).validate();

        assert_eq!(
            checked,
            Err(ConfigError::DuplicateLoginProvider("sso".into()))
        );
    }

    fn allowlist(patterns: &[&str]) -> AuthConfig {
        AuthConfig {
            email_allowlist: patterns.iter().map(|p| (*p).to_owned()).collect(),
            ..AuthConfig::default()
        }
    }

    #[test]
    fn allows_every_address_of_a_listed_domain_whatever_its_case() {
        let auth = allowlist(&["@acme.example"]);

        assert!(auth.allows("Ada@ACME.example"));
        assert!(!auth.allows("ada@acme.example.evil"));
        assert!(!auth.allows("ada@sub.acme.example"));
    }

    #[test]
    fn folds_only_ascii_letters_when_it_compares() {
        let auth = allowlist(&["@kin.example"]);

        assert!(!auth.allows("ada@\u{212a}in.example"));
    }

    #[test]
    fn allows_a_listed_address_and_no_other_of_its_domain() {
        let auth = allowlist(&["kim@oss.example"]);

        assert!(auth.allows("kim@oss.example"));
        assert!(!auth.allows("lin@oss.example"));
    }

    #[test]
    fn allows_nobody_with_an_empty_allowlist() {
        assert!(!AuthConfig::default().allows("ada@acme.example"));
    }

    #[test]
    fn refuses_an_allowlist_entry_that_is_no_address_or_domain() {
        for pattern in ["acme.example", "@", "*@acme.example"] {
            let checked = allowlist(&[pattern]).validate();

            assert_eq!(
                checked,
                Err(ConfigError::EmailPattern(pattern.into())),
                "{pattern}"
            );
        }
    }

    fn hosts(entries: &[&str]) -> AllowedHosts {
        AllowedHosts(entries.iter().map(|&e| e.to_owned()).collect())
    }

    #[test]
    fn allows_a_host_listed_without_a_port_on_443_only() {
        let hosts = hosts(&["llm.internal.example"]);

        let allowed = [443, 8443].map(|port| hosts.allows("llm.internal.example", port));

        assert_eq!(allowed, [true, false]);
    }

    #[test]
    fn allows_a_host_on_the_port_it_is_listed_with() {
        let hosts = hosts(&["llm.internal.example:8443", "[fd00::1]:9000"]);

        assert!(hosts.allows("LLM.internal.example", 8443));
        assert!(hosts.allows("[fd00::1]", 9000));
        assert!(!hosts.allows("other.example", 8443));
    }

    #[test]
    fn allows_every_host_under_a_wildcard_domain_at_any_depth() {
        let hosts = hosts(&["*.git.example"]);

        let allowed =
            ["gitlab.git.example", "eu.gitlab.GIT.example"].map(|host| hosts.allows(host, 443));

        assert_eq!(allowed, [true, true]);
    }

    #[test]
    fn keeps_the_wildcard_domain_itself_and_its_lookalikes_out() {
        let hosts = hosts(&["*.git.example"]);

        let allowed = [
            "git.example",
            "evilgit.example",
            "git.example.evil",
            ".git.example",
            "a..git.example",
        ]
        .map(|host| hosts.allows(host, 443));

        assert_eq!(allowed, [false; 5]);
    }

    #[test]
    fn holds_a_wildcard_to_its_port() {
        let hosts = hosts(&["*.git.example:8443"]);

        let allowed = [443, 8443].map(|port| hosts.allows("gitlab.git.example", port));

        assert_eq!(allowed, [false, true]);
    }

    #[test]
    fn refuses_a_host_entry_with_a_scheme_a_path_or_a_wildcard_inside() {
        for entry in [
            "https://llm.example",
            "llm.example/v1",
            "llm.example:port",
            "",
            "*",
            "*.",
            "**.example",
            "gitlab.*.example",
            "*example",
            "*.[fd00::1]",
        ] {
            let checked = hosts(&[entry]).validate();

            assert_eq!(
                checked,
                Err(ConfigError::AllowedHost(entry.into())),
                "{entry}"
            );
        }
    }

    #[test]
    fn fills_every_optional_setting_with_its_safe_default() {
        let json = minimal();

        let config: OperatorConfig = serde_json::from_value(json).unwrap();

        let repo = &config.projects[0].repositories[0];
        assert_eq!(repo.concurrency, NonZeroU32::MIN);
        assert!(!repo.auto_merge);
        assert!(!repo.auto_release.enabled);
        assert_eq!(repo.allowed_authors, None);
        assert_eq!(config.projects[0].context, []);
        assert_eq!(config.timing, Timing::default());
        assert_eq!(config.engines.pi.pass_env, Vec::<String>::new());
        assert_eq!(
            config.forges[&ForgeId("github".into())],
            ForgeConfig::Github {
                url: "https://github.com".into(),
                api_url: "https://api.github.com".into(),
                app_id: 1234,
                private_key_file: "/run/secrets/app.pem".into(),
            }
        );
    }

    #[test]
    fn reads_durations_written_for_humans() {
        let mut json = minimal();
        json["timing"] =
            serde_json::json!({"ci_timeout": "90m", "close_unanswered_after": "14days"});

        let config: OperatorConfig = serde_json::from_value(json).unwrap();

        assert_eq!(config.timing.ci_timeout, Duration::from_mins(90));
        assert_eq!(
            config.timing.close_unanswered_after,
            Some(Duration::from_hours(14 * 24))
        );
    }

    #[test]
    fn rejects_an_unknown_setting() {
        let mut json = minimal();
        json["auto_merge"] = serde_json::json!(true);

        let config = serde_json::from_value::<OperatorConfig>(json);

        assert!(config.is_err());
    }

    #[test]
    fn adds_the_repositorys_sensitive_paths_to_the_defaults() {
        let mut json = minimal();
        json["projects"][0]["repositories"][0]["sensitive_paths"] = serde_json::json!(["infra/**"]);
        let config: OperatorConfig = serde_json::from_value(json).unwrap();

        let paths: Vec<_> = config.projects[0].repositories[0]
            .sensitive_paths()
            .collect();

        assert_eq!(paths.len(), DEFAULT_SENSITIVE_PATHS.len() + 1);
        assert!(paths.contains(&"infra/**"));
        assert!(paths.contains(&"**/CLAUDE.md"));
    }

    #[test]
    fn finds_the_changed_files_on_a_sensitive_path() {
        let mut json = minimal();
        json["projects"][0]["repositories"][0]["sensitive_paths"] = serde_json::json!(["infra/**"]);
        let config: OperatorConfig = serde_json::from_value(json).unwrap();
        let files: Vec<String> = [
            "mise.toml",
            ".github/workflows/ci.yaml",
            "CLAUDE.md",
            "docs/CLAUDE.md",
            "crates/core/Cargo.toml",
            "requirements-dev.txt",
            "infra/dns/main.tf",
            "src/main.rs",
            "mise.toml.bak",
            "infra",
            ".github/dependabot.yml",
        ]
        .map(String::from)
        .to_vec();

        let sensitive = config.projects[0].repositories[0].sensitive_files(&files);

        assert_eq!(sensitive, &files[..7]);
    }

    #[test]
    fn guards_every_file_the_engine_reads_instructions_from() {
        let config: OperatorConfig = serde_json::from_value(minimal()).unwrap();
        let files: Vec<String> = [
            ".agents/skills/release/SKILL.md",
            ".pi/settings.json",
            ".pi/extensions/gate.ts",
            "AGENTS.md",
            "web/AGENTS.md",
        ]
        .map(String::from)
        .to_vec();

        let sensitive = config.projects[0].repositories[0].sensitive_files(&files);

        assert_eq!(sensitive, files);
    }

    #[test]
    fn accepts_projects_spread_over_several_forges() {
        let config = two_forges();

        let result = config.validate();

        assert_eq!(result, Ok(()));
    }

    #[test]
    fn refuses_a_repository_or_a_context_on_an_undefined_forge() {
        let mut on_repo = two_forges();
        on_repo.projects[1].repositories[0].forge = ForgeId("gitea".into());
        let mut on_context = two_forges();
        on_context.projects[0].context[0].forge = ForgeId("gitea".into());

        let results = [on_repo.validate(), on_context.validate()];

        assert_eq!(
            results,
            [
                Err(ConfigError::UnknownForge(
                    "gitea:acme/blog".into(),
                    ForgeId("gitea".into())
                )),
                Err(ConfigError::UnknownForge(
                    "the context of `shop`".into(),
                    ForgeId("gitea".into())
                )),
            ]
        );
    }

    #[test]
    fn refuses_a_repository_in_two_projects() {
        let mut config = two_forges();
        config.projects[1].repositories[0].path = "acme/shop".into();

        let result = config.validate();

        assert_eq!(
            result,
            Err(ConfigError::SharedRepository(RepoRef::new(
                "github",
                "acme/shop"
            )))
        );
    }

    #[test]
    fn refuses_a_duplicate_or_empty_project() {
        let mut duplicate = two_forges();
        duplicate.projects[1].name = "shop".into();
        let mut empty = two_forges();
        empty.projects[1].repositories.clear();

        let results = [duplicate.validate(), empty.validate()];

        assert_eq!(
            results,
            [
                Err(ConfigError::DuplicateProject("shop".into())),
                Err(ConfigError::EmptyProject("blog".into())),
            ]
        );
    }

    #[test]
    fn finds_the_project_managing_a_repository_on_any_forge() {
        let config = two_forges();

        let project = config.project_of(&RepoRef::new("corp", "platform/auth"));

        assert_eq!(project.map(|p| p.name.as_str()), Some("shop"));
    }

    #[test]
    fn lets_a_project_read_its_context_but_manage_only_its_repositories() {
        let config = two_forges();
        let project = &config.projects[0];
        let repos = [
            RepoRef::new("github", "acme/shop"),
            RepoRef::new("corp", "platform/libs/proto"),
            RepoRef::new("github", "acme/blog"),
        ];

        let access = repos.map(|r| (project.manages(&r), project.reads(&r)));

        assert_eq!(access, [(true, true), (false, true), (false, false)]);
    }

    #[test]
    fn resolves_issue_urls_on_every_configured_forge() {
        let config = two_forges();

        let target = config.forge_directory().resolve(
            &DependencyRef::Url("https://gitlab.corp.example/platform/auth/-/issues/3".into()),
            &RepoRef::new("github", "acme/shop"),
        );

        assert_eq!(
            target,
            Some(TicketId {
                repo: RepoRef::new("corp", "platform/auth"),
                issue: IssueNumber(3),
            })
        );
    }

    fn with_roles(roles: serde_json::Value) -> OperatorConfig {
        let mut json = minimal();
        json["database"]["roles"] = roles;
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn names_an_unset_role_after_its_component() {
        let config = with_roles(serde_json::json!({}));

        let role = config.database.role(Component::Scheduler);

        assert_eq!(
            role,
            Role {
                user: "fournil_scheduler".into(),
                password_file: None,
            }
        );
    }

    #[test]
    fn reads_a_role_as_written() {
        let config = with_roles(serde_json::json!({
            "ui": {"user": "shop_ui", "password_file": "/run/secrets/postgres-ui"},
        }));

        let role = config.database.role(Component::Ui);

        assert_eq!(
            role,
            Role {
                user: "shop_ui".into(),
                password_file: Some("/run/secrets/postgres-ui".into()),
            }
        );
    }

    #[test]
    fn refuses_a_role_for_no_component() {
        let mut json = minimal();
        json["database"]["roles"] = serde_json::json!({"reviewer": {}});

        let result = serde_json::from_value::<OperatorConfig>(json);

        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn refuses_a_role_name_postgres_would_need_quoted() {
        for user in ["Fournil", "fournil-ui", "1ui", "", &"u".repeat(64)] {
            let config = with_roles(serde_json::json!({"ui": {"user": user}}));

            let result = config.validate();

            assert!(
                matches!(&result, Err(ConfigError::RoleName(name)) if name == user),
                "{user}: {result:?}"
            );
        }
    }

    #[test]
    fn refuses_two_components_on_one_role() {
        let config = with_roles(serde_json::json!({"ui": {"user": "fournil_scheduler"}}));

        let result = config.validate();

        assert!(
            matches!(&result, Err(ConfigError::SharedRole(name)) if name == "fournil_scheduler"),
            "{result:?}"
        );
    }
}
