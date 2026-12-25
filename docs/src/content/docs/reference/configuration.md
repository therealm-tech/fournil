---
title: Configuration
description: "Every key of fournil.toml, its type, its default, what reads it, and an example."
sidebar:
  order: 1
---

`fournil migrate`, `fournil standalone`, `fournil ui` and `fournil mcp` read the operator's configuration from a TOML file,
`fournil.toml` in the current directory unless [`--config-file`](/reference/command-line/) names
another. It says what Fournil may do and reach; how a team's tickets run, their models and budgets,
is each workspace's, set in the UI (see [Models and budgets](/use/models-and-budgets/)).

- **Credentials stay in files** the configuration points to, never in the file itself: a key, a
  token, a password, a client secret or a webhook URL is always a `*_file` key.
- **An unknown key is refused**, and so is the file, so a typo never goes unnoticed.
- **`[roles]` and `[budgets]` are refused** with a message naming the workspace's *Profiles*
  page: models and budgets belong to each workspace. A file that still has them moves them to a
  workspace before `fournil standalone` starts again: in the web UI, create a workspace, attach the
  repositories to it under *Admin* as an instance admin, add a model provider under *Model
  providers*, create a budget under *Budget*, and
  set the default models and pick the budget under *Profiles*. Then remove the two
  sections from the file.
- **Durations** are written as `30s`, `10m`, `1h`, `7d`, or combined, `1h 30m`.

In the tables below, a key is written as its path in the file: `.` between tables, `[]` after an
array of tables (`[[projects]]`), and `<name>` for a table's entries the operator names
(`[forges.<name>]`). *Applies to* says which commands read the key and, for the runners and the
engine, which of them it sets.

## Top level

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `state_dir` | path | required | `standalone`, `ui` | Holds the artifact store, the runner's workspaces and mirrors, and the publisher's clones. `fournil ui` reads the artifact store there, so it runs on the same machine as the `fournil standalone` that writes them. |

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
| `database.url` | string | required | `migrate`, `standalone`, `ui`, `gateway`, `messages`, `events` | `postgres://<user>@<host>:<port>/<database>`, with libpq's query parameters such as `sslmode`, and never a password. The user owns the schema, and only `fournil migrate` connects as it; the components reach the same server and database as their own roles. |
| `database.password_file` | path | none | `migrate` | The owner's password, when the server asks for one. |
| `database.roles.<name>.user` | string | `fournil_<name>` | `migrate`, `standalone`, `ui`, `gateway`, `messages`, `events` | The role the component `<name>` connects as: `puller`, `scheduler`, `publisher`, `runner`, `broker`, `gateway` or `ui`. Lowercase letters, digits and `_`, from a letter or `_`. Each component has a role of its own, never the owner's. Role names span the server: two instances on one server give theirs different names. |
| `database.roles.<name>.password_file` | path | none | `migrate`, `standalone`, `ui`, `gateway`, `messages`, `events` | The role's password, which the component connects with and `fournil migrate` sets, on a role it created only. An empty file is refused. Without it, `fournil migrate` leaves the role's password as it is. |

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
gateway; `fournil ui` connects as the UI, and `fournil gateway` as the gateway.

## `[forges.<name>]`

Each forge Fournil reads or manages, named by the operator: a repository is a forge's name and a
path. At least one is required. See [Forges](/architecture/forges/).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `forges.<name>.kind` | `github` or `gitlab` | required | `standalone`, `ui`, `mcp` | Which adapter speaks to it. |
| `forges.<name>.url` | URL | `https://github.com` for `github`; required for `gitlab` | `standalone`, `ui`, `mcp` | Where the forge serves its web pages. A GitLab instance must be served over `https`. |
| `forges.<name>.api_url` | URL | `https://api.github.com` | `github` | The REST API of a GitHub Enterprise Server. |
| `forges.<name>.app_id` | integer | required for `github` | `github` | The GitHub App Fournil authenticates as. |
| `forges.<name>.private_key_file` | path | required for `github` | `github` | The GitHub App's private key, a PEM file. |
| `forges.<name>.token_file` | path | required for `gitlab` | `gitlab` | An access token with the `api` scope and the Maintainer role on the managed projects. |

```toml
[forges.github]
kind = "github"
app_id = 123456
private_key_file = "/run/secrets/github-app.pem"

[forges.corp]
kind = "gitlab"
url = "https://gitlab.example.com"
token_file = "/run/secrets/gitlab-token"
```

The GitHub App has read and write access to contents, issues, pull requests, actions and
workflows, and read access to checks, commit statuses and metadata, and is installed on every
owner whose repositories Fournil reads or manages.

## `[[projects]]`

The repositories Fournil manages, grouped into projects whose agents share a context. At least one
is required. See [Runs](/architecture/runs/#mirrors) for the mirrors and
[Broker](/architecture/broker/).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `projects[].name` | string | required | `standalone`, `ui`, `mcp` | Unique on the instance. `fournil messages --project` filters on it. |
| `projects[].broker` | boolean | `false` | `standalone` | Lets the project's author runs share facts through the broker while their tickets advance in parallel. With the Kubernetes or the Docker runner, needs its `broker`. |
| `projects[].context[].forge` | forge name | required | `standalone` | The forge of a repository the agents read, never work on. |
| `projects[].context[].path` | string | required | `standalone` | Its path: exact, `group/*` for the repositories right under a namespace, or `group/**` for those at any depth. |

```toml
[[projects]]
name = "shop"
broker = true
context = [{ forge = "corp", path = "platform/libs/**" }]
```

## `[[projects.repositories]]`

The repositories of a project, each in one project only.

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `projects[].repositories[].forge` | forge name | required | `standalone`, `ui`, `mcp` | The forge it lives on. |
| `projects[].repositories[].path` | string | required | `standalone`, `ui`, `mcp` | Its path there, `owner/name` or `group/subgroup/name`. |
| `projects[].repositories[].concurrency` | integer ≥ 1 | `1` | `standalone` | How many of its tickets run at once. |
| `projects[].repositories[].auto_merge` | boolean | `false` | `standalone` | Enables the forge's native auto-merge once every gate passes. Needs a required CI check on the repository. |
| `projects[].repositories[].allowed_authors` | list of strings | anyone | `standalone` | When set, only the issues of these accounts become tickets. |
| `projects[].repositories[].sensitive_paths` | list of globs | none | `standalone` | Paths that turn auto-merge off for a pull request touching them, on top of the [built-in ones](/security/invariants/). `**` stands for any number of directories, `*` for any part of a name. |
| `projects[].repositories[].max_diff_lines` | integer | `1000` | `standalone` | Above this many changed lines, auto-merge is off for the pull request. |

```toml
[[projects.repositories]]
forge = "github"
path = "acme/shop"
concurrency = 2
auto_merge = true
allowed_authors = ["ada"]
sensitive_paths = ["infra/**"]
max_diff_lines = 1000
```

## `[model_providers]`

The key the workspaces' credentials are sealed under. See
[Models and budgets](/workflow/models-and-budgets/) and [Forge connections](/workflow/forge-connections/).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `model_providers.public_key_file` | path | none | `standalone`, `ui` | The X25519 public key the workspaces' model credentials and forge connection credentials are sealed to, in PEM, as [`fournil key-pair`](/reference/command-line/#fournil-key-pair) writes it. It seals and cannot open. Without it, no provider with a credential and no forge connection can be added or changed. |
| `model_providers.private_key_file` | path | none | `standalone` | The private key of `public_key_file`, in PEM (PKCS#8): the only key that opens the stored credentials. Without it, no run on a provider with a credential starts, and no forge connection is checked again. |
| `model_providers.previous_private_key_files` | list of paths | none | `standalone` | The private keys a [rotation](/operate/deploy/#rotating-the-credentials-key-pair) replaced. Before each tick, `fournil standalone` seals again to the current public key what they open. |
| `model_providers.legacy_key_file` | path | none | `standalone` | A symmetric key, 32 bytes or more read as they are, that model credentials are sealed under with AES-256-GCM. Before each tick, `fournil standalone` seals again to the public key what it opens. |

```toml
[model_providers]
public_key_file = "/run/secrets/fournil-model-credentials.pub"
private_key_file = "/run/secrets/fournil-model-credentials.pem"
```

## `allowed_hosts`

Where a URL a workspace gives may point: the base URL of an OpenAI-compatible
[model provider](/workflow/models-and-budgets/), the instance of a GitLab
[forge connection](/workflow/forge-connections/). A workspace admin can then never point Fournil at
an internal service the operator did not list.

:::caution[A host serves both purposes]
A host listed for a GitLab instance can also be a model provider's base URL, and the reverse. A
`*.` entry trusts every name under its domain as DNS resolves it, so it belongs on a domain whose
records only the operator's own people create.
:::

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `allowed_hosts` | list of strings | none | `standalone`, `ui` | Over `https` only: `host` for port 443, `host:port` for another, an IPv6 address in brackets, and `*.` before a domain for every host under it at any depth, the domain itself excluded. Empty, no workspace can add an OpenAI-compatible provider or a GitLab connection. |

```toml
allowed_hosts = ["gitlab.com", "*.git.internal.example", "llm.internal.example", "gpu.internal.example:8443"]
```

## `[engines.pi]`

The settings of the engine, [pi](/architecture/runs/#engine).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `engines.pi.pass_env` | list of strings | none | `standalone`, every runner | The variables of Fournil's own environment the engine receives, such as a proxy's. It gets no other. A run reaches its model through the [model gateway](/architecture/model-gateway/), with a token of its own, never with anything from here. |

```toml
[engines.pi]
pass_env = ["HTTPS_PROXY"]
```

## `[runner]`

What every runner shares. See [Runs](/architecture/runs/) and
[Run sandbox](/security/sandbox/).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `runner.env` | table of strings | none | `standalone`, every runner; `ui` | Variables every run gets, over everything Fournil sets. The web UI passes them to pi when it lists the models' prices. |
| `runner.identity.name` | string | `fournil` | `standalone`, every runner | The name the agents' commits are from. |
| `runner.identity.email` | string | `fournil@localhost` | `standalone`, every runner | The email the agents' commits are from. |
| `runner.stop_grace` | duration | `10s` | `standalone`, every runner | How long an engine asked to stop has before it is killed. |

```toml
[runner]
env = { UV_CACHE_DIR = "/var/cache/fournil/uv" }
identity = { name = "fournil", email = "fournil@localhost" }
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
| `runner.local.mise` | path | `mise` | `standalone`, local runner | The mise that installs each repository's tools for the author. |
| `runner.local.pi.program` | path | `pi` | `standalone`, every runner; `ui` | pi's binary. A bare name is looked up on the `PATH` when Fournil starts, and every run launches the absolute path found. `fournil standalone` refuses to start when it is not found or does not start with an empty home: name the binary a launcher such as a version manager's shim runs (`mise which pi`). Under the Kubernetes and Docker runners, and in `fournil ui`, it only lists the models and their prices. |

```toml
[runner.local]
home = "/etc/fournil/agent-home"
git = "git"
mise = "mise"

[runner.local.pi]
program = "/usr/local/bin/pi"
```

## `[runner.kubernetes]`

Starts each run in a Kubernetes pod of its own instead of a process of Fournil's host. See
[the Kubernetes mode](/modes/kubernetes/) and
[Run sandbox](/security/sandbox/).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `runner.kubernetes.image` | string | required | Kubernetes runner | The image the run pods start from, with pi, Node.js, git and mise. |
| `runner.kubernetes.namespace` | string | `fournil-runs` | Kubernetes runner | The namespace of the run pods, which holds nothing else and serves one instance. |
| `runner.kubernetes.kubeconfig` | path | the cluster Fournil runs in | Kubernetes runner | A kubeconfig, its current context used, when Fournil runs beside the cluster. |
| `runner.kubernetes.runtime_class` | string | none | Kubernetes runner | The `RuntimeClass` the run pods run with, a sandboxing runtime such as gVisor's. |
| `runner.kubernetes.requests` | table of strings | none | Kubernetes runner | The resources each run pod requests, as Kubernetes quantities. |
| `runner.kubernetes.limits` | table of strings | none | Kubernetes runner | The resource limits of each run pod, as Kubernetes quantities. |
| `runner.kubernetes.storage` | string | none | Kubernetes runner | The most disk a run's files may take, as a Kubernetes quantity: the size of the pod's two empty directories. |
| `runner.kubernetes.start_timeout` | duration | `5m` | Kubernetes runner | How long a run pod may take to start, its image pulled. |
| `runner.kubernetes.deadline` | duration | `24h` | Kubernetes runner | How long a run pod may live: the cluster kills it past that, whatever becomes of Fournil. |
| `runner.kubernetes.broker.listen` | address | none | Kubernetes runner | Where the broker binds for the run pods, such as `0.0.0.0:7070`. Needed when a project turns the broker on; refused alongside `kubeconfig`, since Fournil must then run in the cluster. |
| `runner.kubernetes.broker.url` | URL | none | Kubernetes runner | The URL the run pods reach the broker at, such as a Service's. |
| `runner.kubernetes.gateway.url` | URL | required | Kubernetes runner | The URL the run pods reach [`fournil gateway`](/reference/command-line/#fournil-gateway) at, which they call their model through, such as a Service's: `http://fournil-gateway.fournil.svc:7080`. |
| `runner.kubernetes.gateway.public_key_file` | path | required | Kubernetes runner | The gateway's X25519 public key, in PEM, which Fournil seals the credentials of the runs in flight to. `fournil gateway` holds its private key. The key of `model_providers` is refused. |

```toml
[runner.kubernetes]
image = "registry.example.com/fournil-run:1.10.0"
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

Beside the cluster rather than in it, Fournil names its kubeconfig and runs no broker for the pods.
It never calls the gateway, whose URL stays the one the run pods reach; both connect to the same
database:

```toml
[runner.kubernetes]
image = "registry.example.com/fournil-run:1.10.0"
kubeconfig = "/etc/fournil/kubeconfig"
gateway = { url = "http://fournil-gateway.fournil.svc:7080", public_key_file = "/etc/fournil/fournil-gateway.pub" }
```

## `[runner.docker]`

Starts each run in a container of its own on a Docker or Podman host instead of a process of
Fournil's host, through the engine's API. Refused alongside `[runner.kubernetes]`. See
[the Docker Compose mode](/modes/docker-compose/) and
[Run sandbox](/security/sandbox/#docker-runner).

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `runner.docker.image` | string | required | Docker runner | The image the run containers start from, with pi, Node.js, git and mise: the Kubernetes runner's. |
| `runner.docker.socket` | path | `/var/run/docker.sock` | Docker runner | The Unix socket of the engine's API, preferably a rootless Docker's or Podman's: whoever holds a rootful Docker's socket is root on the host. |
| `runner.docker.network` | string | `fournil-runs` | Docker runner | The network of the run containers, which the operator creates, IPv4 only, and filters. |
| `runner.docker.instance` | string | `fournil` | Docker runner | The name of this instance on the host, which labels its containers: at start, it removes those of the same name its previous run left, and no other's. Lowercase letters, digits and dashes, from a letter or a digit. |
| `runner.docker.runtime` | string | the engine's default | Docker runner | The OCI runtime the run containers run with, a sandboxing one such as gVisor's `runsc`. |
| `runner.docker.memory` | size | `4g` | Docker runner | The most memory a run container may use, its `/tmp` included: bytes, or a number and `k`, `m` or `g`. |
| `runner.docker.cpus` | number | `2` | Docker runner | The CPUs a run container may use, such as `1.5`. |
| `runner.docker.pids` | integer | `4096` | Docker runner | The most processes a run container may hold. |
| `runner.docker.deadline` | duration | `24h` | Docker runner | How long a run container may live: it ends past that, and the engine removes it, whatever becomes of Fournil. |
| `runner.docker.broker.listen` | address | none | Docker runner | Where the broker binds for the run containers: the network's gateway, such as `172.30.0.1:7070`. Needed when a project turns the broker on. |
| `runner.docker.broker.url` | URL | none | Docker runner | The URL the run containers reach the broker at, which the network's firewall lets through. |
| `runner.docker.gateway.listen` | address | required | Docker runner | Where the [model gateway](/architecture/model-gateway/) inside `fournil standalone` listens for the run containers: the network's gateway, on a port of its own, such as `172.30.0.1:7080`. |
| `runner.docker.gateway.url` | URL | required | Docker runner | The URL the run containers reach the model gateway at, which the network's firewall lets through. |

```toml
[runner.docker]
image = "fournil-run:1.10.0"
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
| `timing.poll_interval` | duration | `1m` | `standalone` | How often Fournil reads the forges. The web UI shows what the last reading gave. |
| `timing.ci_timeout` | duration | `1h` | `standalone` | How long CI may stay pending before the ticket goes to `needs-human`. |
| `timing.reminder_interval` | duration | `24h` | `standalone`, `ui` | How often an unanswered question is recalled on the issue. |
| `timing.close_unanswered_after` | duration | never | `standalone` | Closes an issue whose question stays unanswered this long. |
| `timing.stuck_after` | duration | `7d` | `standalone` | How long a ticket may stay `blocked` before [`ticket.stuck`](/workflow/ticket-lifecycle/#a-ticket-blocked-for-too-long) is sent. |

```toml
[timing]
poll_interval = "1m"
ci_timeout = "1h"
reminder_interval = "24h"
close_unanswered_after = "14d"
stuck_after = "7d"
```

## `[[webhooks]]`

The chat webhooks the [notifier](/architecture/components/#notifier) posts to.

| Key | Type | Default | Applies to | Description |
| --- | --- | --- | --- | --- |
| `webhooks[].kind` | `slack`, `discord` or `teams` | required | `standalone` | A text message for Slack and Discord, an Adaptive Card for a Teams Workflows webhook. |
| `webhooks[].url_file` | path | required | `standalone` | The webhook's URL, `https` only. A webhook URL grants posting, so it is a credential. |

```toml
[[webhooks]]
kind = "slack"
url_file = "/run/secrets/slack-webhook"
```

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
