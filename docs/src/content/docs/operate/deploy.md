---
title: Deploy Fournil
description: "Install Fournil, write its configuration and start it."
sidebar:
  order: 1
---

## Pick an execution mode

Where the agents run is the execution mode, set by the runner the configuration picks:

| Mode | Where each run goes | What keeps runs apart | Fits |
| --- | --- | --- | --- |
| [Standalone](/modes/standalone/) | a process of Fournil's host, under Fournil's account | nothing: an agent reads what Fournil's account reads | one team, on repositories it trusts |
| [Docker Compose](/modes/docker-compose/) | a container of its own, on the host Compose runs Fournil on | the container, its limits and a filtered network | several teams on one host |
| [Kubernetes](/modes/kubernetes/) | a pod of its own in a cluster | the pod, its Secret and NetworkPolicies | several teams, with a cluster |

[Run sandbox](/security/sandbox/) details what each mode isolates.

## Prerequisites

Every mode needs:

- A model provider, which each workspace adds in the UI: an Anthropic API key, a Claude
  subscription token (`claude setup-token` prints one), or an endpoint speaking the OpenAI API.
- On GitHub, a GitHub App installed on every owner whose repositories Fournil reads or manages,
  with read and write access to contents, issues, pull requests, actions and workflows, and read
  access to checks, commit statuses and metadata. Its private key is a PEM file.
- On GitLab, an access token with the `api` scope and the Maintainer role on the managed projects,
  in a file.

The [Docker Compose](/modes/docker-compose/) mode brings the rest: its page says what the host
needs. The [standalone](/modes/standalone/) and [Kubernetes](/modes/kubernetes/) modes run the
`fournil` binary on a host, which needs:

- Git.
- The [pi](https://github.com/earendil-works/pi) coding agent, `pi`, at the version Fournil is
  tested with, on Node.js ≥ 22.19:

  ```sh
  npm install --global @earendil-works/pi-coding-agent@1.10.0
  ```

- A PostgreSQL database, and an account that owns it: Fournil creates its tables there when it
  starts.
- A Rust toolchain, to build Fournil:

  ```sh
  cargo install --locked --git https://github.com/therealm-tech/fournil fournil
  ```

## Configuration

Fournil reads its settings from `fournil.toml` in the current directory, or the file
`--config-file` names. Only `state_dir`, `database.url`, `forges` and `projects` are required,
and `auth.super_admin`:

```toml
state_dir = "/var/lib/fournil"

[database]
url = "postgres://fournil@db.example.com:5432/fournil?sslmode=verify-full"
password_file = "/run/secrets/postgres-password"

[forges.github]
kind = "github"
app_id = 123456
private_key_file = "/run/secrets/github-app.pem"

[[projects]]
name = "shop"

[[projects.repositories]]
forge = "github"
path = "acme/shop"

[model_providers]
key_file = "/run/secrets/fournil-model-credentials.key"

[auth]
super_admin = { email = "ops@example.com", password_file = "/run/secrets/fournil-admin" }
```

The [configuration reference](/reference/configuration/) lists every other key: auto-merge and
auto-release, the runners, the timings, the chat webhooks and the login providers. The key file
seals the workspaces' model credentials: 32 random bytes or more.

```sh
openssl rand -out /run/secrets/fournil-model-credentials.key 32
```

## Running Fournil

```sh
fournil standalone
```

It first applies the database migrations it lacks, then serves [the web UI](/operate/web-ui/) on `127.0.0.1:8080`. Only one `fournil standalone` works on a database at
a time: a second one refuses to start. It then polls the forges every
[`timing.poll_interval`](/reference/configuration/#timing) and moves each ticket a step further.
`SIGTERM` or `SIGINT` stops the web UI and the loop together, once the current tick has ended: it stops the agents still running,
and the next `fournil standalone` resumes their sessions.

Fournil works the repositories a workspace holds, once that workspace's defaults set a model for
every role, and leaves the others alone. So before the first ticket, open
[the web UI](/operate/web-ui/), create a [workspace](/use/workspaces/), attach the repositories
to it, and give it a [model provider and its defaults](/use/models-and-budgets/).

## Starting a ticket

A maintainer, an account with the triage role or more, starts a ticket by labelling an issue that
has a milestone `fournil::ready`; the label then shows where the ticket stands
([Ticket lifecycle](/workflow/ticket-lifecycle/)). Removing the `fournil::*` label cancels
it.

The maintainer picks a profile of the workspace for a ticket with its label
`fournil::profile::<name>`: the ticket's runs then take the profile's models for the roles it
sets, the defaults' for the others, and count against the profile's budget. A profile label
someone below triage applied last counts for nothing. Two such labels, or one naming no profile,
hand the ticket to a person. Fournil reads the labels again before each attempt, so a change
applies from the next one, and what the ticket spent so far still counts.
