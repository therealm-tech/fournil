<p align="center">
  <img src="assets/logo.svg" alt="Fournil logo" width="200">
</p>

# fournil

[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/therealm-tech/fournil/badge)](https://scorecard.dev/viewer/?uri=github.com/therealm-tech/fournil)

A software factory: coding agents work through your tickets, from a labelled issue to a
merged pull request.

## Description

You discuss a change with an AI, which turns it into tickets. You label the ones to do, and
Fournil takes the most urgent first: a coding agent implements each one, another reviews the change,
and it is merged once CI is green.

It works on GitHub and GitLab, runs its agents on the host, in containers or in Kubernetes pods,
and has a web UI where each team, in a workspace of its own, follows its tickets and brings its
own models and budget.

The documentation is at **[therealm-tech.github.io/fournil](https://therealm-tech.github.io/fournil/)**: the guides,
the architecture, and the reference of every configuration key. A model reads it from
[`llms.txt`](https://therealm-tech.github.io/fournil/llms.txt).

## The need

A coding agent handles one task at a time, when someone starts it. Getting a whole batch of
tickets done means picking each one, launching an agent, sending its work to review and merging.

Fournil runs that loop. The human work is deciding what to build.

## Getting started

To try Fournil on your machine with Docker alone, see
[On your machine, to try it](https://therealm-tech.github.io/fournil/modes/docker-compose/#on-your-machine-to-try-it).

### Prerequisites

- Git, and the [pi](https://github.com/earendil-works/pi) coding agent, on Node.js ≥ 22.19:

  ```sh
  npm install --global @earendil-works/pi-coding-agent@1.10.0
  ```

- A GitHub or GitLab account, a PostgreSQL database, and a Rust toolchain.

For several teams, Fournil runs each of its components and each agent apart: in containers of one Linux
host with [Docker Compose](https://therealm-tech.github.io/fournil/modes/docker-compose/), which needs
none of these but the forge account, or in pods, with
[Kubernetes](https://therealm-tech.github.io/fournil/modes/kubernetes/).
[Deploy Fournil](https://therealm-tech.github.io/fournil/operate/deploy/) gives the details.

### Installation

```sh
cargo install --locked --git https://github.com/therealm-tech/fournil fournil
```

### Configuration

A minimal `fournil.toml`:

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

Roles, models, budgets, repositories, sensitive paths and webhooks belong to each workspace, set in the
web UI.
[`sensitive_paths`](https://therealm-tech.github.io/fournil/reference/configuration/#sensitive_paths)
only sets the list a new workspace starts with.

Every other key is in the
[configuration reference](https://therealm-tech.github.io/fournil/reference/configuration/).

### Usage

Migrate the database, which also gives each component its role, then start the factory and its
web UI:

```sh
fournil migrate
```

```sh
fournil standalone --listen 0.0.0.0:8080 --public-url https://fournil.example.com
```

Sign in as the super admin, create a workspace, attach the repositories, add a model provider, then
label an issue `fournil::ready`. The
[guides](https://therealm-tech.github.io/fournil/operate/deploy/) take it from there.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0: see [LICENSE](LICENSE).
