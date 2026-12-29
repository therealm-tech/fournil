use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::repository::{MAX_GLOBS, is_glob};

/// What fournil may do, set by the operator and out of reach of any repository. Credentials
/// are files, never values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OperatorConfig {
    #[serde(default)]
    pub engines: Engines,
    #[serde(default)]
    pub runner: RunnerConfig,
    #[serde(default)]
    pub timing: Timing,
    #[serde(default)]
    pub quotas: Quotas,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub model_providers: ModelProvidersConfig,
    /// The hosts a workspace may point fournil at: an OpenAI-compatible provider, a GitLab
    /// instance. Empty, none.
    #[serde(default)]
    pub allowed_hosts: AllowedHosts,
    /// The hosts a workspace's webhook may point at beside those of its chat. Apart from
    /// `allowed_hosts`: a webhook's URL picks any path of its host.
    #[serde(default)]
    pub webhook_hosts: AllowedHosts,
    /// The globs a new workspace starts with as its sensitive paths, which its admins then edit.
    #[serde(default = "default_sensitive_paths")]
    pub sensitive_paths: Vec<String>,
    /// Holds the runs' workspaces, the mirrors and the publisher's clones, all made again when
    /// missing.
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

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("the login provider `{0}` is defined twice")]
    DuplicateLoginProvider(String),
    #[error("the login provider `{id}`: {reason}")]
    LoginProvider { id: String, reason: &'static str },
    #[error("`{0}` in `auth.email_allowlist` is neither an email address nor `@` and a domain")]
    EmailPattern(String),
    #[error("`{entry}` in `{list}` is not `host` or `host:port`, with at most a leading `*.`")]
    AllowedHost { list: &'static str, entry: String },
    #[error(
        "`{0}` in `sensitive_paths` is no glob Fournil takes: 1 to 255 bytes on one line, at most \
         16 names deep, no `/` at either end or doubled, no `.` or `..`, and `**` alone between \
         slashes"
    )]
    SensitivePath(String),
    #[error("`sensitive_paths` holds more than {MAX_GLOBS} globs")]
    TooManySensitivePaths,
    #[error("`runner.kubernetes` and `runner.docker` are both set: pick one runner")]
    TwoRunners,
    #[error(
        "`runner.docker.instance` is `{0}`: lowercase letters, digits and dashes only, from a \
         letter or a digit"
    )]
    InstanceName(String),
    #[error(
        "`runner.docker.gateway` takes either `listen`, for the gateway inside `fournil \
         standalone`, or `public_key_file`, the key of a `fournil gateway` apart"
    )]
    DockerGateway,
    #[error(
        "`{0}` in `database.roles` is no role name: lowercase letters, digits and `_`, from a \
         letter or `_`, 63 at most"
    )]
    RoleName(String),
    #[error(
        "`quotas.run_duration` is `{}`: whole minutes, from 1m to {}",
        humantime_serde::re::humantime::format_duration(*.0),
        humantime_serde::re::humantime::format_duration(MAX_RUN_DURATION)
    )]
    RunDuration(Duration),
    #[error("two components of `database.roles` connect as `{0}`: give each a role of its own")]
    SharedRole(String),
}

impl OperatorConfig {
    /// Checks what serde cannot.
    ///
    /// # Errors
    ///
    /// The first inconsistency found.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.runner.kubernetes.is_some() && self.runner.docker.is_some() {
            return Err(ConfigError::TwoRunners);
        }
        if let Some(docker) = &self.runner.docker {
            docker.validate()?;
        }
        self.database.validate()?;
        self.quotas.validate()?;
        self.allowed_hosts.validate("allowed_hosts")?;
        self.webhook_hosts.validate("webhook_hosts")?;
        if self.sensitive_paths.len() > MAX_GLOBS {
            return Err(ConfigError::TooManySensitivePaths);
        }
        if let Some(glob) = self.sensitive_paths.iter().find(|glob| !is_glob(glob)) {
            return Err(ConfigError::SensitivePath(glob.clone()));
        }
        self.auth.validate()
    }
}

/// The paths through which an agent could widen its own power or get around the gates. The
/// directories of agents and of mise are there under their bare name too, which is what a link or a
/// submodule put in their place changes.
#[must_use]
pub fn default_sensitive_paths() -> Vec<String> {
    [
        ".github/workflows/**",
        ".github/actions/**",
        ".gitlab-ci.yml",
        ".gitlab/ci/**",
        "**/CODEOWNERS",
        "**/.gitmodules",
        "**/.gitattributes",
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
        "**/.claude",
        "**/.claude/**",
        "**/CLAUDE.md",
        "**/CLAUDE.MD",
        "**/.agents",
        "**/.agents/**",
        "**/.pi",
        "**/.pi/**",
        "**/AGENTS.md",
        "**/AGENTS.MD",
        "**/AGENTS.override.md",
        "mise.toml",
        "mise.*.toml",
        ".mise.toml",
        ".mise.*.toml",
        "mise.lock",
        "mise",
        "mise/**",
        ".mise",
        ".mise/**",
        ".config",
        ".config/mise",
        ".config/mise.toml",
        ".config/mise.*.toml",
        ".config/mise.lock",
        ".config/mise/**",
        ".tool-versions",
    ]
    .map(String::from)
    .to_vec()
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
    /// The X25519 public key of the runners apart, in PEM, which the scheduler seals each run's
    /// credentials to. Without it, a scheduler with no runner in its process starts no run.
    #[serde(default)]
    pub public_key_file: Option<PathBuf>,
    /// The X25519 private key of `public_key_file`, in PEM (PKCS#8), which every `fournil runner`
    /// has, and nothing else.
    #[serde(default)]
    pub private_key_file: Option<PathBuf>,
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
    /// Where the runs reach the broker, when they run apart from fournil's host.
    #[must_use]
    pub fn broker(&self) -> Option<&BrokerEndpoint> {
        let kubernetes = self.kubernetes.as_ref().map(|k| &k.broker);
        kubernetes.or_else(|| self.docker.as_ref().map(|d| &d.broker))
    }
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            env: BTreeMap::new(),
            identity: GitIdentity::default(),
            stop_grace: stop_grace(),
            public_key_file: None,
            private_key_file: None,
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
    #[serde(default)]
    pub pi: LocalPi,
}

impl Default for LocalRunnerSettings {
    fn default() -> Self {
        Self {
            home: None,
            git: git_program(),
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

/// The cluster the runs' pods start in, which fournil runs in too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct KubernetesConfig {
    /// The namespace of the run pods, which holds nothing else.
    #[serde(default = "runs_namespace")]
    pub namespace: String,
    /// The image the run pods' engine starts from.
    pub image: String,
    /// The image the agents' commands run in, in a container apart from their engine's.
    pub tools_image: String,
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
    /// Where the run pods reach the broker: a `NetworkPolicy` admits them alone to it.
    pub broker: BrokerEndpoint,
    /// The `fournil gateway` the run pods reach their model through.
    pub gateway: GatewayService,
}

/// The model gateway of the run pods, one replica of it or several.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GatewayService {
    /// The URL the run pods reach it at, such as a Service's:
    /// `http://fournil-gateway.fournil.svc:7080`.
    pub url: String,
    /// The file holding its public key, in PEM, which fournil seals the credentials of the runs
    /// in flight to: the gateway alone opens them, with its private key.
    pub public_key_file: PathBuf,
}

/// Where a server of fournil's listens for the runs, and the URL they reach it at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    /// The address the server binds, such as `0.0.0.0:7070`.
    pub listen: SocketAddr,
    /// The URL the runs reach it at, such as `http://172.30.0.1:7080`.
    pub url: String,
}

/// Where the runs reach the broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BrokerEndpoint {
    /// The address `fournil standalone` serves it at, such as `0.0.0.0:7070`. Without it,
    /// `fournil broker` serves it, on as many replicas as wanted.
    pub listen: Option<SocketAddr>,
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
    /// The name of this instance of fournil on the host, which labels its containers: its runners
    /// remove those of the runs nobody follows any more, and no other's.
    #[serde(default = "docker_instance")]
    pub instance: String,
    /// The network of the run containers, which the operator creates and filters.
    #[serde(default = "runs_network")]
    pub network: String,
    /// The image the run containers' engine starts from.
    pub image: String,
    /// The image the agents' commands run in, in a container apart from their engine's.
    pub tools_image: String,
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
    /// Where the run containers reach the broker: an address of the host on the runs'
    /// network, which its firewall lets them reach.
    pub broker: BrokerEndpoint,
    /// The model gateway of the run containers.
    pub gateway: DockerGateway,
}

/// The model gateway of the run containers, inside `fournil standalone` or apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DockerGateway {
    /// The URL the run containers reach it at, which their network's firewall lets through.
    pub url: String,
    /// Where the gateway inside `fournil standalone` listens: an address of the host on the runs'
    /// network. Refused with `public_key_file`.
    #[serde(default)]
    pub listen: Option<SocketAddr>,
    /// The file holding the public key of a `fournil gateway` apart, in PEM, which fournil seals
    /// the credentials of the runs in flight to.
    #[serde(default)]
    pub public_key_file: Option<PathBuf>,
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
        if !valid {
            return Err(ConfigError::InstanceName(instance.clone()));
        }
        if self.gateway.listen.is_some() == self.gateway.public_key_file.is_some() {
            return Err(ConfigError::DockerGateway);
        }
        Ok(())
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
    /// How long a ticket may stay blocked before `ticket.stuck` is sent.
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

/// The longest a quota lets a run last.
pub const MAX_RUN_DURATION: Duration = Duration::from_hours(365 * 24);

/// What each user may use, over all the workspaces they created. An instance admin sets the
/// exceptions, which the database holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Quotas {
    /// How many runs may go at once.
    #[serde(default = "concurrent_runs")]
    pub concurrent_runs: NonZeroU32,
    /// How long a run may last before it is stopped, in whole minutes.
    #[serde(default = "run_duration", with = "humantime_serde")]
    #[cfg_attr(test, schemars(with = "String"))]
    pub run_duration: Duration,
}

impl Quotas {
    fn validate(&self) -> Result<(), ConfigError> {
        let duration = self.run_duration;
        let whole = duration.subsec_nanos() == 0 && duration.as_secs().is_multiple_of(60);
        if whole && !duration.is_zero() && duration <= MAX_RUN_DURATION {
            Ok(())
        } else {
            Err(ConfigError::RunDuration(duration))
        }
    }
}

impl Default for Quotas {
    fn default() -> Self {
        Self {
            concurrent_runs: concurrent_runs(),
            run_duration: run_duration(),
        }
    }
}

fn concurrent_runs() -> NonZeroU32 {
    const { NonZeroU32::new(10).unwrap() }
}

fn run_duration() -> Duration {
    Duration::from_hours(4)
}

/// The workspaces' model providers, forge connections and webhooks: the keys their credentials are
/// sealed with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ModelProvidersConfig {
    /// The X25519 public key credentials are sealed to, in PEM, which `fournil ui` reads.
    /// Without it, no model provider or forge connection can be created or changed.
    #[serde(default)]
    pub public_key_file: Option<PathBuf>,
    /// The X25519 private key of `public_key_file`, in PEM (PKCS#8), which the puller,
    /// the scheduler and the publisher read: the only key that opens the credentials. Without it, no run starts on a provider
    /// with a credential, and no forge connection is checked again.
    #[serde(default)]
    pub private_key_file: Option<PathBuf>,
    /// The other private keys that open credentials during a rotation, the next one or the former
    /// one: the scheduler seals again to the current public key what they open.
    #[serde(default)]
    pub previous_private_key_files: Vec<PathBuf>,
    /// A symmetric key of 32 bytes or more, read as they are, that credentials may be sealed
    /// under with AES-256-GCM: the scheduler seals again to the public key what it opens.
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
    fn validate(&self, list: &'static str) -> Result<(), ConfigError> {
        for entry in &self.0 {
            if host_and_port(entry).is_none() {
                let entry = entry.clone();
                return Err(ConfigError::AllowedHost { list, entry });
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

/// The host and the port of an entry of [`AllowedHosts`], 443 when it names none.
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

    fn minimal() -> serde_json::Value {
        serde_json::json!({
            "state_dir": "/var/lib/fournil",
            "database": {"url": "postgres://fournil@localhost/fournil"},
        })
    }

    fn in_pods() -> serde_json::Value {
        let mut json = minimal();
        json["runner"] = serde_json::json!({
            "kubernetes": {
                "image": "registry.example/fournil-run:1", "tools_image": "fournil-tools:1",
                "broker": {
                    "listen": "0.0.0.0:7070",
                    "url": "http://fournil-broker.fournil.svc:7070",
                },
                "gateway": {
                    "url": "http://fournil-gateway.fournil.svc:7080",
                    "public_key_file": "/run/secrets/fournil-gateway.pub",
                },
            },
        });
        json
    }

    fn with_quotas(quotas: serde_json::Value) -> Result<OperatorConfig, serde_json::Error> {
        let mut json = minimal();
        json["quotas"] = quotas;
        serde_json::from_value(json)
    }

    #[test]
    fn limits_every_user_when_the_configuration_sets_no_quota() {
        let config: OperatorConfig = serde_json::from_value(minimal()).unwrap();

        let quotas = config.quotas;

        assert_eq!(quotas.concurrent_runs.get(), 10);
        assert_eq!(quotas.run_duration, Duration::from_hours(4));
    }

    #[test]
    fn refuses_a_run_duration_no_run_could_keep_to_or_that_no_clock_holds() {
        for duration in ["0s", "30s", "90s", "366days"] {
            let config = with_quotas(serde_json::json!({"run_duration": duration})).unwrap();

            let checked = config.validate();

            assert!(
                matches!(checked, Err(ConfigError::RunDuration(_))),
                "{duration}: {checked:?}"
            );
        }
    }

    #[test]
    fn refuses_a_quota_of_no_run_at_all() {
        let config = with_quotas(serde_json::json!({"concurrent_runs": 0}));

        assert!(config.is_err());
    }

    #[test]
    fn starts_a_workspace_with_every_file_an_agent_could_widen_its_power_through() {
        let config: OperatorConfig = serde_json::from_value(minimal()).unwrap();

        let sensitive = crate::repository::RepositorySettings::default()
            .sensitive_files(
                &config.sensitive_paths,
                &[
                    ".github/workflows/ci.yaml",
                    ".gitlab-ci.yml",
                    "docs/CODEOWNERS",
                    ".claude/settings.json",
                    ".agents/skills/release/SKILL.md",
                    ".pi/settings.json",
                    "CLAUDE.md",
                    "web/AGENTS.md",
                    "AGENTS.override.md",
                    "AGENTS.MD",
                    "web/CLAUDE.MD",
                    "mise.toml",
                    "mise.lock",
                    ".mise.toml",
                    "mise.local.toml",
                    ".config/mise/conf.d/node.toml",
                    ".tool-versions",
                    ".agents",
                    "crates/core/Cargo.toml",
                ]
                .map(String::from),
            )
            .len();

        assert_eq!(sensitive, 19);
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn refuses_a_sensitive_path_too_deep_to_match_quickly() {
        let mut json = minimal();
        json["sensitive_paths"] = serde_json::json!(["**/".repeat(16) + "a"]);
        let config: OperatorConfig = serde_json::from_value(json).unwrap();

        let result = config.validate();

        assert!(matches!(result, Err(ConfigError::SensitivePath(_))));
    }

    #[test]
    fn serves_the_broker_where_the_run_pods_reach_it() {
        let config: OperatorConfig = serde_json::from_value(in_pods()).unwrap();

        let broker = config.runner.broker().map(|b| b.url.as_str());

        assert_eq!(broker, Some("http://fournil-broker.fournil.svc:7070"));
    }

    #[test]
    fn leaves_the_broker_to_a_process_of_its_own() {
        let mut json = in_pods();
        json["runner"]["kubernetes"]["broker"] =
            serde_json::json!({"url": "http://fournil-broker.fournil.svc:7070"});

        let config: OperatorConfig = serde_json::from_value(json).unwrap();

        assert_eq!(config.runner.broker().unwrap().listen, None);
    }

    #[test]
    fn serves_the_broker_where_the_run_containers_reach_it() {
        let config = in_containers(
            &serde_json::json!({"image": "fournil-run:1", "tools_image": "fournil-tools:1"}),
        );

        let broker = config.runner.broker().map(|b| b.url.as_str());

        assert_eq!(broker, Some("http://172.30.0.1:7070"));
    }

    #[test]
    fn refuses_run_pods_without_a_broker_or_a_gateway() {
        for server in ["broker", "gateway"] {
            let mut json = in_pods();
            json["runner"]["kubernetes"]
                .as_object_mut()
                .unwrap()
                .remove(server);

            let result = serde_json::from_value::<OperatorConfig>(json);

            assert!(
                result.is_err_and(|e| e.to_string().contains(server)),
                "a Kubernetes runner without a {server}"
            );
        }
    }

    fn in_containers(docker: &serde_json::Value) -> OperatorConfig {
        let mut docker = docker.clone();
        docker["gateway"] = serde_json::json!({
            "listen": "172.30.0.1:7080",
            "url": "http://172.30.0.1:7080",
        });
        docker["broker"] = serde_json::json!({
            "listen": "172.30.0.1:7070",
            "url": "http://172.30.0.1:7070",
        });
        let mut json = minimal();
        json["runner"] = serde_json::json!({ "docker": docker });
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn refuses_a_docker_gateway_that_is_neither_inside_nor_apart_or_both() {
        let mut config = in_containers(
            &serde_json::json!({"image": "fournil-run:1", "tools_image": "fournil-tools:1"}),
        );
        let inside = config.runner.docker.clone().unwrap().gateway;
        let key = Some(PathBuf::from("/run/secrets/fournil-gateway.pub"));
        let neither = DockerGateway {
            listen: None,
            ..inside.clone()
        };
        let both = DockerGateway {
            public_key_file: key,
            ..inside
        };

        for (gateway, what) in [(neither, "neither"), (both, "both")] {
            config.runner.docker.as_mut().unwrap().gateway = gateway;
            let validated = config.validate();
            assert!(
                matches!(validated, Err(ConfigError::DockerGateway)),
                "{what}: {validated:?}"
            );
        }
    }

    #[test]
    fn refuses_run_containers_without_a_broker_or_a_gateway() {
        for server in ["broker", "gateway"] {
            let mut docker =
                serde_json::json!({"image": "fournil-run:1", "tools_image": "fournil-tools:1"});
            for other in ["broker", "gateway"].iter().filter(|s| **s != server) {
                docker[other] = serde_json::json!({
                    "listen": "172.30.0.1:7070",
                    "url": "http://172.30.0.1:7070",
                });
            }
            let mut json = minimal();
            json["runner"] = serde_json::json!({ "docker": docker });

            let result = serde_json::from_value::<OperatorConfig>(json);

            assert!(
                result.is_err_and(|e| e.to_string().contains(server)),
                "a Docker runner without a {server}"
            );
        }
    }

    #[test]
    fn reads_the_container_limits_as_written() {
        let config = in_containers(&serde_json::json!({
            "image": "fournil-run:1", "tools_image": "fournil-tools:1",
            "memory": "512m",
            "cpus": 1.5,
        }));

        let docker = config.runner.docker.unwrap();

        assert_eq!((docker.memory, docker.cpus), (512 << 20, 1_500_000_000));
    }

    #[test]
    fn bounds_the_run_containers_by_default() {
        let config = in_containers(
            &serde_json::json!({"image": "fournil-run:1", "tools_image": "fournil-tools:1"}),
        );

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
        json["runner"] = serde_json::json!({"docker": {"image": "i", "tools_image": "fournil-tools:1", "memory": "4 tons"}});

        let result = serde_json::from_value::<OperatorConfig>(json);

        assert!(result.is_err());
    }

    #[test]
    fn refuses_two_isolated_runners() {
        let mut config = in_containers(
            &serde_json::json!({"image": "fournil-run:1", "tools_image": "fournil-tools:1"}),
        );
        config.runner.kubernetes = serde_json::from_value::<OperatorConfig>(in_pods())
            .unwrap()
            .runner
            .kubernetes;

        let result = config.validate();

        assert!(matches!(result, Err(ConfigError::TwoRunners)), "{result:?}");
    }

    #[test]
    fn refuses_an_instance_name_docker_cannot_carry() {
        let config = in_containers(
            &serde_json::json!({"image": "i", "tools_image": "fournil-tools:1", "instance": "Prod/1"}),
        );

        let result = config.validate();

        assert!(
            matches!(result, Err(ConfigError::InstanceName(_))),
            "{result:?}"
        );
    }

    #[test]
    fn starts_the_run_pods_in_their_own_namespace_by_default() {
        let config: OperatorConfig = serde_json::from_value(in_pods()).unwrap();

        let kubernetes = config.runner.kubernetes.unwrap();

        assert_eq!(
            (kubernetes.namespace.as_str(), kubernetes.start_timeout),
            ("fournil-runs", Duration::from_mins(5))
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
            let checked = hosts(&[entry]).validate("allowed_hosts");

            assert_eq!(
                checked,
                Err(ConfigError::AllowedHost {
                    list: "allowed_hosts",
                    entry: entry.into()
                }),
                "{entry}"
            );
        }
    }

    #[test]
    fn fills_every_optional_setting_with_its_safe_default() {
        let json = minimal();

        let config: OperatorConfig = serde_json::from_value(json).unwrap();

        assert_eq!(config.timing, Timing::default());
        assert_eq!(config.engines.pi.pass_env, Vec::<String>::new());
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
