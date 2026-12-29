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
- A forge account for each workspace, which connects it in the UI: a GitHub App it creates from
  there, a GitHub fine-grained token, or a GitLab access token with the `api` scope and the
  Maintainer role on the projects to manage
  ([Forge connections](/use/workspaces/#forge-connections)).

The [Docker Compose](/modes/docker-compose/) mode brings the rest, and the
[Kubernetes](/modes/kubernetes/) mode all but the database below: their pages say what the host and the
cluster need, and how to set Fournil up there. The [standalone](/modes/standalone/) mode runs the
`fournil` binary on a host, which needs:

- Git.
- The [pi](https://github.com/earendil-works/pi) coding agent, `pi`, at the version Fournil is
  tested with, on Node.js ≥ 22.19:

  ```sh
  npm install --global @earendil-works/pi-coding-agent@1.10.0
  ```

- Git 2.41 or later: every review fails with an older one.
- A PostgreSQL database, 16 or later, and an account that owns it and may create roles
  (`CREATEROLE`): [`fournil migrate`](#migrating-the-database) creates the tables there, and a
  role for each component. On a cluster upgraded from PostgreSQL 14 or older, take back the
  right of every role to create in the schema `public` first, with
  `REVOKE CREATE ON SCHEMA public FROM PUBLIC`.
- A Rust toolchain, to build Fournil:

  ```sh
  cargo install --locked --git https://github.com/therealm-tech/fournil fournil
  ```

## Configuration

Fournil reads its settings from `fournil.toml` in the current directory, or the file
`--config-file` names. Only `state_dir`, `database.url` and `auth.super_admin` are required, and the key pair of
`model_providers` for a workspace to store any credential:

```toml
state_dir = "/var/lib/fournil"

[database]
url = "postgres://fournil@db.example.com:5432/fournil?sslmode=verify-full"
password_file = "/run/secrets/postgres-password"

[database.roles.scheduler]
password_file = "/run/secrets/postgres-scheduler-password"

[database.roles.ui]
password_file = "/run/secrets/postgres-ui-password"

[database.roles.gateway]
password_file = "/run/secrets/postgres-gateway-password"

[model_providers]
public_key_file = "/run/secrets/fournil-model-credentials.pub"
private_key_file = "/run/secrets/fournil-model-credentials.pem"

[auth]
super_admin = { email = "ops@example.com", password_file = "/run/secrets/fournil-admin" }
```

`database.url` names the owner, which only `fournil migrate` connects as; `fournil standalone`
connects as the scheduler's role, the UI's and the model gateway's, and `fournil ui` as the UI's,
each role with its own password file. The [configuration reference](/reference/configuration/) lists every other key:
the runners, the timings, the login providers and the
[hosts](/reference/configuration/#allowed_hosts) a workspace may connect to, such as a GitLab
instance, and those its [webhooks](/reference/configuration/#webhook_hosts) may point to beside Slack, Discord
and Teams. A key pair seals the workspaces' model and forge credentials and their webhooks' URLs: the web UI is given only its
public key, which seals, and the puller, the scheduler and the publisher its private key, which alone
opens them.

```sh
fournil key-pair --private-key-file /run/secrets/fournil-model-credentials.pem --public-key-file /run/secrets/fournil-model-credentials.pub
```

`openssl genpkey -algorithm X25519`, with OpenSSL 1.1.1 or later, writes the same private key,
and `openssl pkey -pubout` its public key.

The roles' passwords are drawn at random too, one file each, readable only by the account the
component runs as:

```sh
for role in scheduler ui gateway; do openssl rand -base64 -out "/run/secrets/postgres-$role-password" 24; done
```

`fournil controller` and `fournil scheduler` connect as the scheduler's role. `fournil puller`,
`fournil publisher`, `fournil runner` and `fournil broker` each have one of their own, and so a password
more, `[database.roles.<component>]`. The runners and the model gateway apart also have a key pair each
([`[runner]`](/reference/configuration/#runner), [`fournil
gateway`](/reference/command-line/#fournil-gateway)): the [Docker Compose](/modes/docker-compose/) and
[Kubernetes](/modes/kubernetes/) modes set them all.

### Rotating the credentials key pair

1. Write a new key pair with `fournil key-pair`.
2. Add the new private key to `model_providers.previous_private_key_files` of every `fournil
   standalone`, `controller`, `scheduler`, `puller` and `publisher`, those waiting for their turn
   included, and restart them. Go on once all have: one that lacks the new key opens nothing that the
   next step seals to it.
3. Give them the new private key in `private_key_file` and the former one in
   `previous_private_key_files`, give every `fournil standalone` and `fournil ui` the new public key in
   `public_key_file`, and restart them all. Before each tick, the scheduler at work seals every
   credential again to its current public key, and logs how many.
4. Once a tick has passed since, with no warning in its log that it cannot
   seal a credential again, remove the former key from `previous_private_key_files`, restart
   them all, and destroy the former private key.

Forge connection tokens and webhook URLs are sealed again the same way. A credential no configured
key opens stays as it is: the scheduler logs it once, a run on its provider goes to a person, its
forge connection is marked unusable at its next check, and its webhook gets no message until its URL is
entered again. A rotation keeps a leaked private key from
opening what is sealed afterwards, not what a copy of the database already holds: the remedy for a
leak is a rotation and a new credential for every provider, forge connection and webhook.

### Rotating the runners' key pair

Write a new key pair with `fournil key-pair`, give its private key to every [`fournil
runner`](/reference/command-line/#fournil-runner) in `runner.private_key_file` and its public key to every
`fournil scheduler` and `fournil controller` in `runner.public_key_file`, and restart them. The runs no
runner had claimed end, and are asked for again with the new key.

### Rotating a symmetric key

A database whose credentials are sealed with AES-256-GCM under a symmetric key file is sealed
again the same way: name that file in `model_providers.legacy_key_file` beside the key pair,
and remove it once a tick has passed with no such warning. The symmetric key still opens the
copies of the database taken before: destroy it, or them.

## Migrating the database

```sh
fournil migrate
```

It applies the migrations the database lacks, as the owner, then gives each component its role
([Database roles](/architecture/components/#database-roles)): it creates the roles that are
missing, sets each role's password from its file, and grants each role its tables and nothing
else. Run it before the first start and after every upgrade, before the other commands start:
they refuse a database whose schema is not the one of their build, and one already running goes
on with the schema it started on, so stop them before migrating to a new release. Running it
again sets each password from its file and grants each role anew, so it also applies a new
password file.

When the roles come from elsewhere, such as a PostgreSQL operator that keeps their passwords,
name them in `database.roles.<component>.user` and leave their `password_file` out of the
configuration `fournil migrate` reads: it then grants the roles it finds their tables, and the
owner needs no `CREATEROLE`. It sets the password of none but the roles it created, and refuses
a role it did not create whose `password_file` the configuration names.

## Running Fournil

```sh
fournil standalone
```

It first checks that `fournil migrate` brought the database to the schema of its build, then
serves [the web UI](/operate/web-ui/) on `127.0.0.1:8080`. Only one `fournil standalone` works on
a database at a time: a second one serves the web UI and waits for the first to stop. It then polls the forges every
[`timing.poll_interval`](/reference/configuration/#timing) and moves each ticket a step further.
`SIGTERM` or `SIGINT` stops the web UI and the loops together, once the pass, the tick and the publisher's commands under way have ended: it stops the agents still running,
and the next `fournil standalone` resumes their sessions.

Fournil works the repositories a workspace holds, once that workspace's defaults set a model for
every role, and leaves the others alone. So before the first ticket, open
[the web UI](/operate/web-ui/), create a [workspace](/use/workspaces/), connect a forge account, attach the repositories to
it, and give it a [model provider and its defaults](/use/models-and-budgets/).

## Starting a ticket

A maintainer, an account with the triage role or more, starts a ticket by labelling an issue
`fournil::ready`; the label then shows where the ticket stands ([Ticket
lifecycle](/workflow/ticket-lifecycle/)). Removing the `fournil::*` label cancels it.

The maintainer picks a profile of the workspace for a ticket with its label
`fournil::profile::<name>`: the ticket's runs then take the profile's models for the roles it
sets, the defaults' for the others, and count against the profile's budget, if it has one. A profile label
someone below triage applied last counts for nothing. Two such labels, or one naming no profile,
hand the ticket to a person. Fournil reads the labels again before each attempt, so a change
applies from the next one, and what the ticket spent so far still counts.
