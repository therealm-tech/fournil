---
title: Configuration
description: "Every key of fournil.toml, its type, its default, what reads it, and an example."
sidebar:
  order: 1
---

Every command but `fournil key-pair` reads the operator's configuration from a TOML file,
`fournil.toml` in the current directory unless [`--config-file`](/reference/command-line/) names
another. It says what Fournil may do and reach; how a team's tickets run, their models and budgets,
is each workspace's, set in the UI (see [Models and budgets](/use/models-and-budgets/)).

- **Credentials stay in files** the configuration points to, never in the file itself: a key, a
  token, a password or a client secret is always a `*_file` key.
- **An unknown key is refused**, and so is the file, so a typo never goes unnoticed.
- **`[forges]`, `[projects]`, `[roles]`, `[budgets]` and `[[webhooks]]` are refused** with a message
  naming the page of the web UI that holds them: forge accounts, repositories, models, budgets and
  webhooks belong to each
  [workspace](/use/workspaces/). A file that has them moves them to a workspace, then drops the
  sections.
- **Durations** are written as `30s`, `10m`, `1h`, `7d`, or combined, `1h 30m`.

In the tables below, a key is written as its path in the file: `.` between tables, `[]` after an
array of tables (`[[auth.login_providers]]`), and `<name>` for a table's named entries
(`[database.roles.<name>]`). *Applies to* says which commands read the key and, for the runners and the
engine, which of them it sets. `fournil controller` reads what `puller`, `scheduler` and `publisher`
read.

## Top level

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `state_dir` | path | required | `standalone`, `publisher`, `runner` | Holds the runner's workspaces and mirrors, and the publisher's clones: caches, made again when they are missing. |

```toml
state_dir = "/var/lib/fournil"
```

## `[database]`

The PostgreSQL database that holds the instance lock, the event log, the UI's accounts and the
workspaces, and the role each component connects as. See [State and
events](/architecture/state-and-events/) and [Database
roles](/architecture/components/#database-roles).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `database.url` | string | required | `migrate`, `standalone`, `puller`, `scheduler`, `publisher`, `ui`, `gateway`, `broker`, `messages`, `events` | `postgres://<user>@<host>:<port>/<database>`, with libpq's query parameters such as `sslmode`, and never a password. The user owns the schema, and only `fournil migrate` connects as it; the components reach the same server and database as their own roles. |
| `database.password_file` | path | none | `migrate` | The owner's password, when the server asks for one. |
| `database.roles.<name>.user` | string | `fournil_<name>` | `migrate`, `standalone`, `puller`, `scheduler`, `publisher`, `runner`, `ui`, `gateway`, `broker`, `messages`, `events` | The role the component `<name>` connects as: `puller`, `scheduler`, `publisher`, `runner`, `broker`, `gateway` or `ui`. Lowercase letters, digits and `_`, from a letter or `_`. Each component has a role of its own, never the owner's. Role names span the server: two instances on one server give theirs different names. |
| `database.roles.<name>.password_file` | path | none | `migrate`, `standalone`, `puller`, `scheduler`, `publisher`, `runner`, `ui`, `gateway`, `broker`, `messages`, `events` | The role's password, which the component connects with and `fournil migrate` sets, on a role it created only. An empty file is refused. Without it, `fournil migrate` leaves the role's password as it is. |

```toml
[database]
url = "postgres://fournil@db.example.com:5432/fournil?sslmode=verify-full"
password_file = "/run/secrets/postgres-password"

[database.roles.scheduler]
password_file = "/run/secrets/postgres-scheduler-password"

[database.roles.ui]
password_file = "/run/secrets/postgres-ui-password"

[database.roles.gateway]
password_file = "/run/secrets/postgres-gateway-password"
```

`fournil standalone` connects as the scheduler, as the UI and, unless its runs are pods, as the
gateway; `fournil controller` and `fournil scheduler` connect as the scheduler, `fournil puller` as
the puller, `fournil publisher` as the publisher, `fournil runner` as the runner, `fournil ui` as the UI,
`fournil gateway` as the gateway, and `fournil broker` as the broker.

## `[model_providers]`

The key the workspaces' credentials are sealed under. See
[Models and budgets](/workflow/models-and-budgets/) and [Forge connections](/workflow/forge-connections/).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `model_providers.public_key_file` | path | none | `standalone`, `ui` | The X25519 public key the workspaces' model credentials, forge connection credentials and webhook URLs are sealed to, in PEM, as [`fournil key-pair`](/reference/command-line/#fournil-key-pair) writes it. It seals and cannot open. Without it, no provider with a credential, no forge connection and no webhook can be added or changed. |
| `model_providers.private_key_file` | path | none | `standalone`, `puller`, `scheduler`, `publisher` | The private key of `public_key_file`, in PEM (PKCS#8): the only key that opens the stored credentials. Without it, no run on a provider with a credential starts, no forge connection serves its repositories, and no webhook gets a message. |
| `model_providers.previous_private_key_files` | list of paths | none | `standalone`, `puller`, `scheduler`, `publisher` | The other private keys that open stored credentials during a [rotation](/operate/deploy/#rotating-the-credentials-key-pair): the next one, then the former one. Before each tick, the scheduler seals again to the current public key what they open. |
| `model_providers.legacy_key_file` | path | none | `standalone`, `scheduler` | A symmetric key, 32 bytes or more read as they are, that model credentials are sealed under with AES-256-GCM. Before each tick, the scheduler seals again to the public key what it opens. Leave it out of the configuration of a `puller` or a `publisher`, which would read the file and has no use for it. |

```toml
[model_providers]
public_key_file = "/run/secrets/fournil-model-credentials.pub"
private_key_file = "/run/secrets/fournil-model-credentials.pem"
```

## `allowed_hosts`

Where a URL a workspace gives may point: the base URL of an OpenAI-compatible
[model provider](/workflow/models-and-budgets/), the instance of a GitLab
[forge connection](/workflow/forge-connections/), the registry of a repository's
[tools image](/security/sandbox/#the-tools-image). A workspace admin can then never point Fournil at
an internal service the operator did not list.

:::caution[A host serves every purpose]
A host listed for a GitLab instance can also be a model provider's base URL or a registry, and the reverse. A
`*.` entry trusts every name under its domain as DNS resolves it, so it belongs on a domain whose
records only the operator's own people create.
:::

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `allowed_hosts` | list of strings | none | `standalone`, `puller`, `scheduler`, `publisher`, `ui`, `runner` | Over `https` only: `host` for port 443, `host:port` for another, an IPv6 address in brackets, and `*.` before a domain for every host under it at any depth, the domain itself excluded. Empty, no workspace can add an OpenAI-compatible provider or a GitLab connection, nor name a [tools image](/security/sandbox/#the-tools-image) of its own, whose registry is written as in the image's name: `docker.io`, `ghcr.io`. |

```toml
allowed_hosts = ["gitlab.com", "*.git.internal.example", "llm.internal.example", "gpu.internal.example:8443"]
```

## `webhook_hosts`

The hosts a workspace's [webhook](/use/workspaces/#webhooks) may point to beside those of Slack, Discord
and Teams, which need no entry: a self-hosted chat that takes the same messages.

:::caution[A webhook reaches any path of its host]
A workspace admin picks the whole URL, and Fournil posts to it. List a host that serves a chat and
nothing else; `allowed_hosts` opens none to webhooks.
:::

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `webhook_hosts` | list of strings | none | `standalone`, `scheduler`, `ui` | Written as the entries of [`allowed_hosts`](#allowed_hosts). |

```toml
webhook_hosts = ["chat.internal.example"]
```

## `sensitive_paths`

What a new workspace starts with as its [sensitive paths](/use/workspaces/#sensitive-paths), the
files whose change a person merges. Each workspace has its own copy from then on: a change here
reaches no workspace that exists, and shows in its settings as a difference.

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `sensitive_paths` | list of strings | the list below | `standalone`, `ui` | Globs: `**` stands for any number of directories, `*` for any part of a name. Up to 100, each at most 255 bytes and 16 names deep. Set, it replaces the default whole: empty, a new workspace guards nothing. |

```toml
sensitive_paths = [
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
```

The default holds the paths through which an agent could widen its own power or get around the
gates: CI definitions, code owners, git attributes and submodules, dependency manifests, agents'
instructions and the tools a run installs.

## `[engines.pi]`

The settings of the engine, [pi](/architecture/runs/#engine).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `engines.pi.pass_env` | list of strings | none | `standalone`, every runner | The variables of Fournil's own environment the engine receives, such as a proxy's. It gets no other, and the agent's commands get none of them: theirs go in [`runner.env`](#runner). A run reaches its model through the [model gateway](/architecture/model-gateway/), with a token of its own, never with anything from here. |

```toml
[engines.pi]
pass_env = ["HTTPS_PROXY"]
```

## `[runner]`

What every runner shares. See [Runs](/architecture/runs/) and
[Run sandbox](/security/sandbox/).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `runner.env` | table of strings | none | `standalone`, every runner; `scheduler`, `ui` | Variables every run gets, over everything Fournil sets: the engine and the agent's commands. The web UI passes them to pi when it lists the models' prices. |
| `runner.identity.name` | string | `fournil` | `standalone`, every runner | The name the agents' commits are from. |
| `runner.identity.email` | string | `fournil@localhost` | `standalone`, every runner | The email the agents' commits are from. |
| `runner.public_key_file` | path | none | `scheduler`, `controller` | The X25519 public key of the [runners apart](/architecture/components/#the-runners), in PEM, which the scheduler seals what each run starts from to. Without it, a scheduler with no runner in its process starts no run. With it, the runs reach a `fournil gateway` and a `fournil broker`: `listen` is refused in the `gateway` and the `broker` of the runner. The keys of `model_providers` and of the model gateway are refused. `fournil standalone` draws a key pair of its own and ignores it. |
| `runner.private_key_file` | path | none | `runner` | The private key of `runner.public_key_file`, in PEM (PKCS#8), the same for every [`fournil runner`](/reference/command-line/#fournil-runner), which refuses to start without it. Give it to nothing else. |
| `runner.stop_grace` | duration | `10s` | `standalone`, every runner | How long an engine asked to stop has before it is killed. Past ten seconds, a runner cut off from the database [may stop too late](/security/limitations/). |

```toml
[runner]
env = { UV_CACHE_DIR = "/var/cache/fournil/uv" }
identity = { name = "fournil", email = "fournil@localhost" }
public_key_file = "/etc/fournil/fournil-runner.pub"
private_key_file = "/run/secrets/fournil-runner.pem"
stop_grace = "10s"
```

## `[runner.local]`

The programs and the home runs start from. The local runner is the default: it runs the agents as
processes of Fournil's host. The Kubernetes and Docker runners prepare each run on that host too,
with the same git and home.

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `runner.local.home` | path | an empty home | `standalone`, every runner | The directory each run's home starts as a copy of, the agents' own dotfiles. The home of the account Fournil runs as is never the agent's. |
| `runner.local.git` | path | `git` | `standalone`, every runner | The git Fournil prepares workspaces and bundles with. |
| `runner.local.pi.program` | path | `pi` | `standalone`, every runner; `scheduler`, `ui` | pi's binary. A bare name is looked up on the `PATH` when Fournil starts, and every run launches the absolute path found. `fournil standalone` refuses to start when it is not found or does not start with an empty home: name the binary a launcher such as a version manager's shim runs (`mise which pi`). Under the Kubernetes and Docker runners, and in `fournil ui`, it only lists the models and their prices. |

```toml
[runner.local]
home = "/etc/fournil/agent-home"
git = "git"


[runner.local.pi]
program = "/usr/local/bin/pi"
```

## `[runner.kubernetes]`

Starts each run in a pod of its own, in the cluster Fournil runs in, instead of a
process of Fournil's host. See
[the Kubernetes mode](/modes/kubernetes/) and
[Run sandbox](/security/sandbox/).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `runner.kubernetes.image` | string | required | Kubernetes runner | The image pi runs in, with Node.js and git, from `runner-kubernetes/Dockerfile`. |
| `runner.kubernetes.tools_image` | string | required | Kubernetes runner | The [tools image](/security/sandbox/#the-tools-image) the author's commands run in: Fournil's, from `tools-image/`, or one of your own. A workspace may name another for a [repository](/use/workspaces/#the-tools-of-a-repository). |
| `runner.kubernetes.namespace` | string | `fournil-runs` | Kubernetes runner | The namespace of the run pods, which holds nothing else and serves one instance. |
| `runner.kubernetes.runtime_class` | string | none | Kubernetes runner | The `RuntimeClass` the run pods run with, a sandboxing runtime such as gVisor's. |
| `runner.kubernetes.requests` | table of strings | none | Kubernetes runner | The resources each run requests, as Kubernetes quantities: those of the container the agent's commands run in, or of pi's alone in a run without one. Next to a tools container, pi requests 100m of CPU and 256Mi of memory more. |
| `runner.kubernetes.limits` | table of strings | none | Kubernetes runner | The resource limits of the same container. Next to a tools container, pi has limits of its own, one CPU and 1Gi of memory. |
| `runner.kubernetes.storage` | string | none | Kubernetes runner | The most disk a run's files may take, as a Kubernetes quantity: the size of each of the pod's empty directories. |
| `runner.kubernetes.start_timeout` | duration | `5m` | Kubernetes runner | How long a run pod may take to start, its images pulled. Keep it well under ten minutes, the most a run has to start: past that, a ticket whose tools image is slow to come is started again and again, with no attempt counted. |
| `runner.kubernetes.deadline` | duration | `24h` | Kubernetes runner | How long a run pod may live: the cluster kills it past that, whatever becomes of Fournil. |
| `runner.kubernetes.broker.listen` | address | none | Kubernetes runner | Where `fournil standalone` serves the [broker](/architecture/broker/) for the run pods, such as `0.0.0.0:7070`, behind a policy of your own: those of `runner-kubernetes/manifests` open `fournil broker` alone. Without it, [`fournil broker`](/reference/command-line/#fournil-broker) serves it. |
| `runner.kubernetes.broker.url` | URL | required | Kubernetes runner | The URL the run pods reach the broker at, such as a Service's. |
| `runner.kubernetes.gateway.url` | URL | required | Kubernetes runner | The URL the run pods reach [`fournil gateway`](/reference/command-line/#fournil-gateway) at, which they call their model through, such as a Service's: `http://fournil-gateway.fournil.svc:7080`. |
| `runner.kubernetes.gateway.public_key_file` | path | required | Kubernetes runner | The gateway's X25519 public key, in PEM, which Fournil seals the credentials of the runs in flight to. `fournil gateway` holds its private key. The key of `model_providers` is refused. |

```toml
[runner.kubernetes]
image = "registry.example.com/fournil-run:1.10.0"
tools_image = "registry.example.com/fournil-tools:1.10.0"

namespace = "fournil-runs"
runtime_class = "gvisor"
requests = { cpu = "500m", memory = "1Gi" }
limits = { memory = "4Gi" }
storage = "10Gi"
start_timeout = "5m"
deadline = "24h"
broker = { listen = "0.0.0.0:7070", url = "http://fournil-broker.fournil.svc:7070" }
gateway = { url = "http://fournil-gateway.fournil.svc:7080", public_key_file = "/etc/fournil/fournil-gateway.pub" }
```

## `[runner.docker]`

Starts each run in a container of its own on a Docker or Podman host instead of a process of
Fournil's host, through the engine's API. Refused alongside `[runner.kubernetes]`. See
[the Docker Compose mode](/modes/docker-compose/) and
[Run sandbox](/security/sandbox/#docker-runner).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `runner.docker.image` | string | required | Docker runner | The image pi runs in, with Node.js and git: the Kubernetes runner's. |
| `runner.docker.tools_image` | string | required | Docker runner | The [tools image](/security/sandbox/#the-tools-image) the author's commands run in: Fournil's, from `tools-image/`, or one of your own. The host holds both: the runner pulls only the image a workspace names for a [repository](/use/workspaces/#the-tools-of-a-repository). |
| `runner.docker.socket` | path | `/var/run/docker.sock` | Docker runner | The Unix socket of the engine's API, preferably a rootless Docker's or Podman's: whoever holds a rootful Docker's socket is root on the host. |
| `runner.docker.network` | string | `fournil-runs` | Docker runner | The network of the run containers, which the operator creates, IPv4 only, and filters. |
| `runner.docker.instance` | string | `fournil` | Docker runner | The name of this instance on the host, which labels its containers: its runners share it, and remove the containers of the same name whose run nobody follows any more, and no other's. Lowercase letters, digits and dashes, from a letter or a digit. |
| `runner.docker.runtime` | string | the engine's default | Docker runner | The OCI runtime the run containers run with, a sandboxing one such as gVisor's `runsc`, which has to let the containers of a run share a Unix socket: `runsc` does with `--host-uds=all`. |
| `runner.docker.memory` | size | `4g` | Docker runner | The most memory each container of a run may use, its `/tmp` included: bytes, or a number and `k`, `m` or `g`. Next to a tools container, pi's takes 1 GiB at most. |
| `runner.docker.cpus` | number | `2` | Docker runner | The CPUs a run container may use, such as `1.5`. |
| `runner.docker.pids` | integer | `4096` | Docker runner | The most processes a run container may hold. |
| `runner.docker.deadline` | duration | `24h` | Docker runner | How long a run container may live: it ends past that, and the engine removes it, whatever becomes of Fournil. |
| `runner.docker.broker.listen` | address | none | Docker runner | Where `fournil standalone` serves the [broker](/architecture/broker/) for the run containers: the network's gateway, such as `172.30.0.1:7070`. Without it, [`fournil broker`](/reference/command-line/#fournil-broker) serves it. |
| `runner.docker.broker.url` | URL | required | Docker runner | The URL the run containers reach the broker at, which the network's firewall lets through. |
| `runner.docker.gateway.listen` | address | none | `standalone`, Docker runner | Where the [model gateway](/architecture/model-gateway/) inside `fournil standalone` listens for the run containers: the network's gateway, on a port of its own, such as `172.30.0.1:7080`. Either this or `public_key_file` is set, never both. |
| `runner.docker.gateway.public_key_file` | path | none | Docker runner | The X25519 public key, in PEM, of a [`fournil gateway`](/reference/command-line/#fournil-gateway) apart, which Fournil seals the credentials of the runs in flight to. `fournil standalone` then serves no gateway. [Runners apart](/architecture/components/#the-runners) need it. The key of `model_providers` is refused. |
| `runner.docker.gateway.url` | URL | required | Docker runner | The URL the run containers reach the model gateway at, which the network's firewall lets through. |

```toml
[runner.docker]
image = "fournil-run:1.10.0"
tools_image = "fournil-tools:1.10.0"

socket = "/run/user/1000/docker.sock"
network = "fournil-runs"
instance = "fournil"
runtime = "runsc"
memory = "4g"
cpus = 2
pids = 4096
deadline = "24h"
broker = { listen = "172.30.0.1:7070", url = "http://172.30.0.1:7070" }
gateway = { listen = "172.30.0.1:7080", url = "http://172.30.0.1:7080" }
```

## `[timing]`

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `timing.poll_interval` | duration | `1m` | `standalone`, `puller`, `scheduler` | How long Fournil waits between two readings of the forges. The web UI shows what the last reading gave. |
| `timing.ci_timeout` | duration | `1h` | `standalone`, `scheduler` | How long CI may stay pending before the ticket goes to `needs-human`. |
| `timing.reminder_interval` | duration | `24h` | `standalone`, `scheduler`, `ui` | How often an unanswered question is recalled on the issue. |
| `timing.close_unanswered_after` | duration | never | `standalone`, `scheduler` | Closes an issue whose question stays unanswered this long. |
| `timing.stuck_after` | duration | `7d` | `standalone`, `scheduler` | How long a ticket may stay `blocked` before [`ticket.stuck`](/workflow/ticket-lifecycle/#a-ticket-blocked-for-too-long) is sent. |

```toml
[timing]
poll_interval = "1m"
ci_timeout = "1h"
reminder_interval = "24h"
close_unanswered_after = "14d"
stuck_after = "7d"
```

## `[quotas]`

What each user may use, over all the workspaces they created together. An instance admin sets
[exceptions](/operate/accounts/#quotas) in the web UI.

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `quotas.concurrent_runs` | integer | `10` | `standalone`, `scheduler`, `ui` | The most runs at once, whatever their role, 1 or more. A ticket past it waits. |
| `quotas.run_duration` | duration | `4h` | `standalone`, `scheduler`, `ui` | The longest a run may last, in whole minutes, from `1m` to `365d`. A run past it is stopped, and ends as `timed_out`. |

```toml
[quotas]
concurrent_runs = 10
run_duration = "4h"
```

`fournil ui` only shows them: give it the scheduler's values. A run also ends at the
[`deadline`](#runnerkubernetes) of its pod or container, when that is shorter.

## `[auth]`

Who signs in to the web UI, and how. See [Accounts and sign-in](/operate/accounts/) and
[Sign-in and tokens](/security/sign-in/).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `auth.super_admin.email` | string | none, required by `standalone` and `ui` | `standalone`, `ui` | The instance's first admin, written to the database at every start of the web UI. An account that already has this email becomes the super admin, and loses its API tokens and linked identities. |
| `auth.super_admin.password_file` | path | none, required by `standalone` and `ui` | `standalone`, `ui` | Its password, 12 characters or more: the file wins over any change made from the UI. |
| `auth.email_allowlist` | list of strings | none | `standalone`, `ui` | The emails a first sign-in through a login provider may create an account for: an address, or `@` and a domain for every address there. Empty, nobody signs up that way. |

```toml
[auth]
super_admin = { email = "ops@example.com", password_file = "/run/secrets/fournil-admin" }
email_allowlist = ["ada@example.com", "@acme.example"]
```

## `[[auth.login_providers]]`

Where people sign in besides their email and password, none by default. A provider's callback URL
is `<public URL>/auth/<id>/callback`.

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `auth.login_providers[].id` | string | required | `standalone`, `ui` | Lowercase letters, digits and `-`. It is in the provider's URLs and in each identity it links: never renamed. |
| `auth.login_providers[].kind` | `oidc`, `github` or `gitlab` | required | `standalone`, `ui` | Any OpenID Connect provider, found by discovery; GitHub, through an OAuth App or a GitHub App with the *Email addresses* read permission; GitLab, through an OAuth application with the `openid`, `email` and `profile` scopes. |
| `auth.login_providers[].name` | string | `SSO`, `GitHub` or `GitLab` | `standalone`, `ui` | What the login page shows. |
| `auth.login_providers[].issuer` | URL | required for `oidc` | `oidc` | The issuer, whose `/.well-known/openid-configuration` describes it. |
| `auth.login_providers[].url` | URL | `https://github.com` or `https://gitlab.com` | `github`, `gitlab` | The instance. |
| `auth.login_providers[].api_url` | URL | `https://api.github.com` | `github` | The REST API of a GitHub Enterprise Server. |
| `auth.login_providers[].client_id` | string | required | `standalone`, `ui` | The OAuth client's id. |
| `auth.login_providers[].client_secret_file` | path | required | `standalone`, `ui` | The OAuth client's secret. |

Every URL is `https://`.

```toml
[[auth.login_providers]]
id = "sso"
kind = "oidc"
name = "Acme SSO"
issuer = "https://sso.example.com/realms/acme"
client_id = "fournil"
client_secret_file = "/run/secrets/sso-client"

[[auth.login_providers]]
id = "github"
kind = "github"
client_id = "Iv23li..."
client_secret_file = "/run/secrets/github-oauth"

[[auth.login_providers]]
id = "corp"
kind = "gitlab"
url = "https://gitlab.example.com"
client_id = "8f2c..."
client_secret_file = "/run/secrets/gitlab-oauth"
```
