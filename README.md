<p align="center">
  <img src="assets/logo.svg" alt="fournil logo" width="200">
</p>

# fournil

[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/therealm-tech/fournil/badge)](https://scorecard.dev/viewer/?uri=github.com/therealm-tech/fournil)

A headless software factory: coding agents work through your tickets, and a closed milestone ships a
release.

## Description

You discuss a change with an AI, which turns it into tickets attached to a milestone. fournil watches
the tickets and takes them one by one: a coding agent implements each one, the change is reviewed,
then merged. When a milestone closes, an agent makes the release commit and writes the release note,
which fournil checks against the merged pull requests and puts in the release pull request; once a
person has read it and merged it, fournil tags it and publishes the release with that note.

It has no user interface: it is driven from the command line and through the tickets themselves.

## The need

A coding agent handles one task at a time, when someone starts it. Getting a whole milestone done
means picking each ticket, launching an agent, sending its work to review, merging, and remembering to
cut the release once the last ticket closes.

fournil runs that loop. The human work is deciding what to build.

## Getting started

### Prerequisites

- Git, and [mise](https://mise.jdx.dev/getting-started.html), which installs each managed
  repository's own tools from its `mise.toml` before an author or a releaser runs.
- The [pi](https://github.com/earendil-works/pi) coding agent, `pi`, which needs Node.js ≥ 22.19,
  at the version fournil is tested with:

  ```sh
  mise use -g npm:@earendil-works/pi-coding-agent@1.10.0
  ```

- A model provider for it, which each workspace adds in the UI: an Anthropic API key, a Claude
  subscription token (`claude setup-token` prints one), or an endpoint speaking the OpenAI API.
- On GitHub, a GitHub App installed on every owner whose repositories fournil reads or manages,
  with read and write access to contents, issues, pull requests, actions and workflows, and read
  access to checks, commit statuses and metadata. Its private key is a PEM file.
- On GitLab, an access token with the `api` scope and the Maintainer role on the managed projects,
  in a file.
- A PostgreSQL database, and an account that owns it: fournil creates its tables there when it
  starts.
- A Rust toolchain to build fournil.

### Installation

```sh
cargo install --locked --git https://github.com/therealm-tech/fournil fournil
```

### Configuration

fournil reads its settings from a TOML file, `fournil.toml` in the current directory unless told
otherwise. Credentials stay in files the configuration points to, never in the file itself.

```toml
# Holds the event log, the artifact store, the runner's workspaces and the publisher's clones.
state_dir = "/var/lib/fournil"

[database]
url = "postgres://fournil@db.example.com:5432/fournil?sslmode=verify-full"
# Optional: the password, when the server asks for one. Never in the URL.
password_file = "/run/secrets/postgres-password"

[forges.github]
kind = "github"
app_id = 123456
private_key_file = "/run/secrets/github-app.pem"

[forges.corp]
kind = "gitlab"
url = "https://gitlab.example.com"
token_file = "/run/secrets/gitlab-token"

[[projects]]
name = "shop"
# Lets the project's author runs share facts while their tickets advance in parallel.
broker = true
# Repositories the agents read, never work on: listed, or `group/*`, `group/**`.
context = [{ forge = "corp", path = "platform/libs/**" }]

[[projects.repositories]]
forge = "github"
path = "acme/shop"
concurrency = 2
auto_merge = true
auto_release = { enabled = true, grace = "1h" }
# allowed_authors = ["ada"]
# sensitive_paths = ["infra/**"]
# max_diff_lines = 1000

[[projects.repositories]]
forge = "corp"
path = "platform/auth"

[model_providers]
# Seals the workspaces' model credentials; `fournil run` opens them with it.
key_file = "/run/secrets/fournil-model-credentials.key"

[engines.pi]
# The variables of fournil's environment the agents receive, such as a proxy's. A run reaches its
# model through fournil's model gateway, with a token of its own, never with anything from here.
pass_env = ["HTTPS_PROXY"]

# Optional: what every runner shares.
[runner]
# Set in every run, over everything fournil sets.
env = { UV_CACHE_DIR = "/var/cache/fournil/uv" }
identity = { name = "fournil", email = "fournil@localhost" }
stop_grace = "10s"

# The local runner, the default: agents run as processes of this host. Each run gets a home of
# its own, empty unless `home` names a directory to copy it from, never the home of the account
# fournil runs as.
[runner.local]
home = "/etc/fournil/agent-home"
git = "git"
mise = "mise"

[runner.local.pi]
# pi's binary, looked up on the PATH when fournil starts. Name its path when pi comes through a
# launcher, such as a version manager's shim, that reads its own configuration from HOME.
program = "/usr/local/bin/pi"

# Optional: starts each run in a Kubernetes pod of its own: see "Isolating the runs".
[runner.kubernetes]
image = "registry.example.com/fournil-run:1.10.0"
namespace = "fournil-runs"
# kubeconfig = "/etc/fournil/kubeconfig"  # the cluster fournil runs in when unset
# runtime_class = "gvisor"
requests = { cpu = "500m", memory = "1Gi" }
limits = { memory = "4Gi" }
storage = "10Gi"
start_timeout = "5m"
# The cluster kills a run pod past it, whatever becomes of fournil.
deadline = "24h"
# Where the broker listens for the run pods, needed when a project turns it on; fournil must then
# run in the cluster.
broker = { listen = "0.0.0.0:7070", url = "http://fournil-broker.fournil.svc:7070" }
# The control API of `fournil gateway`, which the run pods reach their model through, and the
# token both read.
gateway = { url = "http://fournil-gateway.fournil.svc:7081", token_file = "/run/secrets/fournil-gateway/token" }

# Optional, instead of [runner.kubernetes]: starts each run in a container of its own, on a
# Docker or Podman host: see "Isolating the runs".
[runner.docker]
image = "fournil-run:1.10.0"
# The engine's API: a rootless Docker's or Podman's socket, preferably.
socket = "/run/user/1000/docker.sock"
network = "fournil-runs"
# Labels this instance's containers: name each instance sharing a host apart.
instance = "fournil"
# runtime = "runsc"
memory = "4g"
cpus = 2
pids = 4096
# The container ends past it, whatever becomes of fournil.
deadline = "24h"
# Where the broker listens for the run containers, needed when a project turns it on: the
# network's gateway, which its firewall lets them reach on that port.
broker = { listen = "172.30.0.1:7070", url = "http://172.30.0.1:7070" }
# Where the model gateway listens for the run containers, which reach their model through it:
# the network's gateway too, on a port of its own.
gateway = { listen = "172.30.0.1:7080", url = "http://172.30.0.1:7080" }

[timing]
poll_interval = "1m"
ci_timeout = "1h"
reminder_interval = "24h"
# close_unanswered_after = "14d"
stuck_after = "7d"

[[webhooks]]
kind = "slack" # or "discord", "teams"
url_file = "/run/secrets/slack-webhook"

# Where `fournil ui` signs people in: see "Watching from a browser".
[auth]
super_admin = { email = "ops@example.com", password_file = "/run/secrets/fournil-admin" }
```

Only `state_dir`, `database.url`, `forges` and `projects` are required, and
`auth.super_admin` for `fournil ui`; the example shows the other settings at their defaults or
with typical values. An unknown setting is refused, and so are `[roles]` and `[budgets]`: each
workspace sets its models and budgets on its *Profiles* page.

A deployment whose file still has them moves them to a workspace before `fournil run` works
again: in `fournil ui`, create a workspace, attach the repositories to it under *Admin* as an
instance admin, add a model provider under *Model providers*, and set the default models and
budget under *Profiles*. Then remove the two sections from the file.

`fournil run` refuses to start when `runner.local.pi.program` is not found or does not start with an empty
home, and every run launches the absolute path it found. Through mise, give the real binary:
`mise which pi`.

The command line takes these options, each also set by its environment variable:

| Variable | Option | Default | Description |
| --- | --- | --- | --- |
| `FOURNIL_CONFIG_FILE` | `--config-file` | `fournil.toml` | The configuration file |
| `FOURNIL_LOG_FILTER` | `--log-filter` | `info` | A `tracing` filter directive, such as `info,scheduler=debug` |
| `FOURNIL_LOG_FORMAT` | `--log-format` | `text` | `text` or `json`, written to standard error |

### Running fournil

```sh
fournil run
```

It polls the forges every `poll_interval` and moves each ticket a step further. A maintainer starts
a ticket by labelling an issue that has a milestone `fournil::ready`; the label then shows where
the ticket stands. It works the repositories a workspace holds, once that workspace's defaults set
a model for every role, and leaves the others alone.

A maintainer, an account with the triage role or more, picks a profile of the workspace for a
ticket with its label `fournil::profile::<name>`: the ticket's runs then take the profile's
models for the roles it sets, the defaults' for the others, and count against the profile's
budget. A profile label someone below triage applied last counts for nothing. Two such labels, or
one naming no profile, hand the ticket to a person. Fournil reads the labels again before each
attempt, so a change applies from the next one, and what the ticket spent so far still counts. It first applies the database migrations it lacks. Only one `fournil run` works
on a database at a time: a second one refuses to start.

`SIGTERM` or `SIGINT` stops it once the current tick has ended: it stops the agents still running,
and the next `fournil run` resumes their sessions.

### Isolating the runs

The agents run as the account fournil runs as, unless `[runner.kubernetes]` starts each run in a
pod of its own, or `[runner.docker]` in a container of its own on one host. Either way, a run
holds nothing of fournil's or of another run, and reaches DNS, the broker, the model gateway and
the internet, but neither fournil's host nor its database. A run reaches its model through the
model gateway, which holds the workspace's credential and counts what the run uses; the run gets
a token of its own.

An instance that several teams share uses one of those two runners: under the local one, an agent
of any workspace reads what fournil's account reads, the other workspaces' runs, transcripts and
credentials included (see Limitations in `ARCHITECTURE.md`).

#### In a Kubernetes cluster

A run pod holds no Secret but its own and no service account token. fournil runs beside the
cluster with a kubeconfig, or in it under a service account of its own; either way the cluster
needs a CNI that enforces NetworkPolicies.

1. Build the run image, which holds pi, Node.js, git and mise, and push it where the cluster
   pulls from. The runs launch the image's pi; fournil still starts the one of
   `[runner.local.pi]` once, to list the models and their prices:

   ```sh
   docker build --file runner-kubernetes/Dockerfile --tag registry.example.com/fournil-run:1.10.0 .
   ```

2. Apply the run namespace, the role fournil's service account `fournil/fournil` gets there, the
   default limits of a run pod and the NetworkPolicies, after adjusting the ports of the broker
   and the model gateway, the labels of fournil's pod, `app.kubernetes.io/name: fournil` and
   `app.kubernetes.io/component: reconciler`, and those of the gateway's,
   `app.kubernetes.io/component: gateway`, to your deployment:

   ```sh
   kubectl apply --filename runner-kubernetes/manifests/namespace.yaml --filename runner-kubernetes/manifests
   ```

   `kubectl` applies the files of a directory alphabetically, so the namespace is applied first on
   its own: the other manifests need it to exist.

3. Draw the control token `fournil run` drives the gateway with, and keep it in a Secret that
   both pods mount:

   ```sh
   openssl rand -hex -out fournil-gateway-token 32
   ```

   ```sh
   kubectl create secret generic fournil-gateway --namespace fournil --from-file=token=fournil-gateway-token
   ```

4. Run `fournil gateway` in a pod of the `fournil` namespace with the gateway's labels, from an
   image holding the `fournil` binary, the Secret mounted under `/run/secrets/fournil-gateway`,
   behind a Service `fournil-gateway` on its two ports:

   ```sh
   fournil gateway --url http://fournil-gateway.fournil.svc:7080 --control-token-file /run/secrets/fournil-gateway/token
   ```

   | Flag | Variable | Default | |
   | --- | --- | --- | --- |
   | `--listen` | `FOURNIL_GATEWAY_LISTEN` | `0.0.0.0:7080` | The address the run pods reach |
   | `--url` | `FOURNIL_GATEWAY_URL` | | The URL the run pods reach that address at |
   | `--control-listen` | `FOURNIL_GATEWAY_CONTROL_LISTEN` | `0.0.0.0:7081` | The address `fournil run` drives it at |
   | `--control-token-file` | `FOURNIL_GATEWAY_CONTROL_TOKEN_FILE` | | The control token, at least 32 bytes |

   Set the control URL and the token's path in `runner.kubernetes.gateway`. Beside the cluster,
   fournil reaches the control port through a way of yours that only it takes, such as
   `kubectl port-forward service/fournil-gateway 7081 --namespace fournil` and
   `url = "http://127.0.0.1:7081"`.

5. With the broker on, give run pods a Service in front of fournil's pod on the broker's port,
   and set its URL in `runner.kubernetes.broker`.

`fournil run` refuses to start when no NetworkPolicy of the namespace isolates the run pods, or
when a run pod it starts there reaches the API server, its node or a cloud's metadata endpoint.
A run namespace serves one fournil instance: each deletes, at start, the run pods it finds there.

#### On a Docker or Podman host

A run container mounts nothing of the host, runs unprivileged on a read-only root filesystem
within memory, CPU and process limits, on a network the host's firewall filters. fournil runs on
the Docker host and talks to the engine's API through its socket. Whoever holds the socket of a
Docker running as root is root on the host: prefer
[rootless Docker](https://docs.docker.com/engine/security/rootless/) or
[Podman](https://podman.io)'s socket, under an account other than fournil's, so that a run
escaping its container gets neither fournil's files nor root. The steps below run on the host,
Linux with `iptables`.

1. Build the run image on the host:

   ```sh
   docker build --file runner-kubernetes/Dockerfile --tag fournil-run:1.10.0 .
   ```

2. Create the runs' network, IPv4 only, its bridge named and its containers kept apart:

   ```sh
   docker network create --driver bridge --subnet 172.30.0.0/24 --opt com.docker.network.bridge.name=fournil-runs --opt com.docker.network.bridge.enable_icc=false fournil-runs
   ```

3. Filter it, as root, giving the model gateway's address and port, and the broker's when a
   project turns the broker on. The rules do not survive a reboot: apply them again once the
   engine has started, from a systemd unit for instance.

   ```sh
   sudo sh runner-docker/firewall.sh fournil-runs --gateway 172.30.0.1:7080 --broker 172.30.0.1:7070
   ```

   A rootless engine keeps its bridges in a network namespace of its own: run the script there,
   through `nsenter` into the namespace of the engine's RootlessKit process, and add a
   `--deny <address>` for each public address of the host, which the runs otherwise reach
   through the engine's user-mode network. Podman's resolver answers the runs on the host:
   add `--dns`, and give netavark the `nftables` firewall driver, whose rules leave the
   script's in force.

The run's files take the disk of the engine's data root, unbounded: give it a filesystem of its
own, apart from fournil's state directory and the database. On a cloud whose resolver sits at a
private or link-local address, set the engine's `dns` to a public resolver, since the runs reach
neither.

`fournil run` refuses to start when the image or the network is missing, when the network has
IPv6 addresses, or when a container it starts there has an IPv6 address or reaches the host on
any of its addresses, the database, a cloud's metadata endpoint, or another container of the
network. It checks every run's container the same way before the run starts. At start, it
removes the run containers of its `instance` it finds on the host.

### Writing tickets from your agent

`fournil mcp` serves ticket creation to your own coding agent over MCP, on stdio, in the projects
of the same configuration file. The ticket format
it expects is the [fournil-tickets](skills/fournil-tickets/SKILL.md) skill, which the server sends
to every client as its instructions.

To have it as a skill in your agent too, for all your projects, in `~/.agents/skills/`, which pi
and other agents read (Claude Code reads `~/.claude/skills/` instead):

```sh
mkdir -p ~/.agents/skills/fournil-tickets
```

```sh
curl -fsSL -o ~/.agents/skills/fournil-tickets/SKILL.md https://raw.githubusercontent.com/therealm-tech/fournil/main/skills/fournil-tickets/SKILL.md
```

For one project only, put it in that project's `.agents/skills/fournil-tickets/` instead.

### Preparing a repository for its releases

fournil makes the release commit, the tag and the forge release; your CI builds and publishes the
artifacts. For that, the repository needs:

- a CI job started by the tag `v<version>` that builds the artifacts and adds them to the existing
  release, `gh release upload v1.2.0 dist/*` on GitHub for instance, rather than creating one;
- optionally, its own release skill under `.agents/skills/`, or a word in its `AGENTS.md`, saying
  how it releases: the agents read neither `.claude/skills/` nor, beside an `AGENTS.md`, a
  `CLAUDE.md`. Without one, the agent follows the
  [fournil-release](skills/fournil-release/SKILL.md) skill: it bumps the version with the
  ecosystem's standard tool, regenerates the lockfiles, updates `CHANGELOG.md` when there is one and
  runs the tests. Copy that skill into the repository to adapt it.

The release note is in the release pull request, between two markers: what is there when you merge
it is what gets published.

### Reading what the agents told each other

In a project whose operator configuration sets `broker: true`, the agents working on its tickets
share facts with one another, such as a contract that changes, and every message lands in the
event log. To read them, with who read each:

```sh
fournil messages --state-dir /var/lib/fournil --project shop
```

`--repository`, `--issue`, `--run` and `--milestone` narrow it down, and `--format json` prints
the events themselves, one per line.

### Watching from a browser

`fournil ui` serves a web UI that shows, per workspace, the board of a milestone and its live flow from the
queue to the merge, what waits on a person, the runs with their transcripts and costs, the
messages agents shared, the history, and the releases.
Its API is public: the reference is at `/docs` on the UI's own address. It reads the same configuration file as
`fournil run`, on the same machine, since it follows its event log and artifact store. It
reads the forges with the same credentials, once every `timing.poll_interval`, which adds to
what `fournil run` spends of their API quota.

Everyone who uses it has an account, and reads the workspaces they are a member of. The
first account is the super admin, set in the configuration file and written to the database at every
start: its password is the file's content, which a restart restores.

```toml
[auth]
super_admin = { email = "ops@example.com", password_file = "/run/secrets/fournil-admin" }
```

The super admin and the admins it names, under *Admin*, create invitation links: whoever opens
one creates a local account, with any email and a password of 12 characters or more. The link
works once, for 7 days, while its creator stays an active admin and keeps their password. Fournil sends no mail and
verifies no email: hand the link over yourself. An admin also disables an account, which logs it
out everywhere and voids its API tokens, and creates a link to reset its password, which
recovers the account: it logs it out everywhere, revokes its API tokens and unlinks its login
providers. Make sure no account has the super admin's email before you set it: that account
becomes the super admin, stripped of its tokens and linked providers.

People can also sign in through a login provider: none by default. Its callback URL is
`<public URL>/auth/<id>/callback`.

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
kind = "github" # an OAuth App, or a GitHub App with the Email addresses read permission
client_id = "Iv23li..."
client_secret_file = "/run/secrets/github-oauth"

[[auth.login_providers]]
id = "corp"
kind = "gitlab" # an OAuth application with the openid, email and profile scopes
url = "https://gitlab.example.com"
client_id = "8f2c..."
client_secret_file = "/run/secrets/gitlab-oauth"
```

A first sign-in through a provider creates an account only when the provider verified the
email and the allowlist names it, or its domain. With no allowlist, nobody signs up that way.
Someone who already has an account links the provider under *Account*, then signs in with
either.

```toml
[auth]
email_allowlist = ["ada@example.com", "@acme.example"]
```

Someone signed in who belongs to no workspace, and anyone who picks *Create a workspace* in the
switcher, follows a guide: the workspace, the forges the instance is connected to, its
repositories, which an instance admin attaches there and anyone else asks one for, a first model
provider, the default models and the default budget, both proposed and
editable. Every step but the workspace can be skipped, and the guide creates no profile; opened
again at `/w/<slug>/setup`, it resumes at the first of these the workspace lacks. Someone who
joins through a member invitation lands in that workspace, without the guide.

Anyone signed in creates a workspace and owns it. An instance admin attaches repositories of the
configuration to it under *Admin*, one workspace at a time; its owners and admins detach them
under *Repositories*, and invite people under
*Members* with a link that works once, for 7 days, for someone who already has an account. The
link shows the workspace's name and the role, and joins only once the person clicks *Join*. A
role says what each member does:

| Role | Reads | Manages |
| --- | --- | --- |
| owner | everything | the workspace, deleting it included, and every member |
| admin | everything | its settings, members and viewers |
| member | everything, transcripts and agents' messages included | nothing |
| viewer | the board, tickets, costs and history, without what agents wrote | nothing |

The last owner can neither leave nor be demoted. An instance admin reads no workspace it is not
a member of. Deleting a workspace removes its members' access and its model credentials at once;
`fournil run` then stops its runs and erases their mirrors, clones, artifacts and transcripts.

A workspace's owners and admins add its model providers under *Model providers*: an Anthropic
API key, a Claude subscription token as `claude setup-token` makes, or an endpoint speaking the
OpenAI API with the models it serves and, optionally, their prices. Fournil proves a credential
with one call listing the provider's models, which costs nothing, before it saves it; it stores
it encrypted and never shows it again, in the UI or the API. An account makes 10 such checks
in 10 minutes, and a workspace's admins 20 together; past that, adding a provider or changing
its credential or base URL waits, and the answer says how long. A new base URL takes the
endpoint's key again. A provider's credential is sealed with a key of the operator's, without
which no provider can be added or changed, and no run on a provider with a credential can start:
`fournil run` opens it at the start of each run, and hands it to that run's agent alone.

```toml
[model_providers]
# 32 random bytes or more, distinct from the session key.
key_file = "/run/secrets/fournil-model-credentials.key"
# Where an OpenAI-compatible endpoint may be: `host` on 443, or `host:port`, over https only.
openai_compatible_hosts = ["llm.internal.example", "gpu.internal.example:8443"]
```

```sh
openssl rand -out /run/secrets/fournil-model-credentials.key 32
```

Replacing the key file makes the stored credentials unreadable: their owners enter them again.

Under *Profiles*, owners and admins set the workspace defaults: the model of each role, the
spec check, the author, the reviewer and the releaser, among their providers' models, and the
default budget: per ticket, attempts, per day, per milestone and per release. A workspace starts
from Haiku for the spec check, Opus to write and review, Sonnet to release, $10 a ticket over 4
attempts and $80 a day. Below them, they create profiles: each changes the model of some roles,
never the releaser's, and has a budget of its own, the defaults' unless they set another. A
profile's name, never `defaults`, is fixed once created and gives it the label
`fournil::profile::<name>`. A budget
in dollars refuses a model with no price, its own or one it follows from the defaults. *Budget*
shows every member and viewer the budget of the defaults and of each profile, and which models
without a price keep a profile in tokens.

Every run of a ticket, its review included, counts against the budget of the ticket's profile,
or the defaults' for a ticket without one; each profile's daily and per-milestone caps count its
own tickets alone. A release run takes the defaults' releaser and `per_release`. A budget in
dollars needs a price for each model at the start of every attempt: pi's catalogue for
Anthropic's models, the declared prices for an OpenAI-compatible endpoint's; a model that lost
its price hands the ticket to a person.

*Tickets* lists every issue of the workspace's repositories that received `fournil::ready`, in
any milestone and state, the open ones unless asked otherwise, filtered by state, milestone,
profile and repository: each with its profile, what it spent against its budget in the profile's
unit, and its attempts. Runs with no price never count as nothing against a budget in dollars:
they show apart. A closed ticket keeps the profile its latest run counted against. The board's
table is that list, on the open milestone.

A login lasts eight hours. Draw a session key so that a restart keeps people logged in:

```sh
openssl rand -out /run/secrets/fournil-session.key 32
```

```sh
fournil ui --listen 0.0.0.0:8080 --public-url https://fournil.example.com
```

| Flag | Variable | Default | |
| --- | --- | --- | --- |
| `--listen` | `FOURNIL_UI_LISTEN` | `127.0.0.1:8080` | The address it listens on |
| `--public-url` | `FOURNIL_UI_PUBLIC_URL` | `http://` and the listen address, on a loopback address only | The URL people reach it at, which login providers and the links it creates point to |
| `--session-key-file` | `FOURNIL_UI_SESSION_KEY_FILE` | a key drawn at start-up | The key signing session cookies, at least 32 random bytes |
| `--allowed-origin` | `FOURNIL_UI_ALLOWED_ORIGINS` | | Origins, such as `https://dash.example.com`, whose pages may read the API with the person's session |
| `--client-ip-header` | `FOURNIL_UI_CLIENT_IP_HEADER` | the connection's address | The header the reverse proxy in front writes the client's address in, such as `X-Forwarded-For`, its last entry read; a request without it counts as the connection's address |

Replacing the session key logs everyone out. Five wrong passwords for one account from one
address, fifty for one account, or twenty from one address refuse more tries for 15 minutes:
behind a reverse proxy, set `--client-ip-header`, or every person counts as the proxy's address.

### Calling the API from a script

A script calls the API with an API token. Create one in the UI, under *API tokens*, for one of
your workspaces: it is shown once, and expires after 1 to 90 days. Send it in the
`Authorization` header:

```sh
curl -H "Authorization: Bearer $FOURNIL_TOKEN" https://fournil.example.com/api/v1/workspaces/acme/repositories
```

A token reads its workspace with your role there, and no other. It manages nothing: that takes
a browser session. Revoke it from the same page; changing the password keeps it working, and
leaving the workspace deletes it.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0: see [LICENSE](LICENSE).
