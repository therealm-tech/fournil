<p align="center">
  <img src="assets/logo.svg" alt="Fournil logo" width="200">
</p>

# fournil

[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/therealm-tech/fournil/badge)](https://scorecard.dev/viewer/?uri=github.com/therealm-tech/fournil)

A software factory: coding agents work through your tickets, and a closed milestone ships a
release.

## Description

You discuss a change with an AI, which turns it into tickets attached to a milestone. Fournil
watches the tickets and takes them one by one: a coding agent implements each one, the change is
reviewed, then merged. When a milestone closes, an agent makes the release commit and writes the
release note, which Fournil checks against the merged pull requests and puts in the release pull
request; once a person has read it and merged it, Fournil tags it and publishes the release with
that note.

It works on GitHub and GitLab, runs its agents on the host, in containers or in Kubernetes pods,
and has a web UI where each team, in a workspace of its own, follows its tickets and brings its
own models and budget.

The documentation is at **[therealm-tech.github.io/fournil](https://therealm-tech.github.io/fournil/)**: the guides,
the architecture, and the reference of every configuration key. A model reads it from
[`llms.txt`](https://therealm-tech.github.io/fournil/llms.txt).

## The need

A coding agent handles one task at a time, when someone starts it. Getting a whole milestone done
means picking each ticket, launching an agent, sending its work to review, merging, and remembering
to cut the release once the last ticket closes.

Fournil runs that loop. The human work is deciding what to build.

## Getting started

### Prerequisites

- Git, and the [pi](https://github.com/earendil-works/pi) coding agent, on Node.js ≥ 22.19:

  ```sh
  npm install --global @earendil-works/pi-coding-agent@1.10.0
  ```

- A GitHub App or a GitLab access token, a PostgreSQL database, and a Rust toolchain.

On a Linux host with Docker, the
[Docker Compose](https://therealm-tech.github.io/fournil/modes/docker-compose/) mode needs none
of these but the forge's credentials, and runs each agent in a container of its own.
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
public_key_file = "/run/secrets/fournil-model-credentials.pub"
private_key_file = "/run/secrets/fournil-model-credentials.pem"

[auth]
super_admin = { email = "ops@example.com", password_file = "/run/secrets/fournil-admin" }
```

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

Sign in as the super admin, create a workspace, attach the repositories, add a model provider,
then label an issue that has a milestone `fournil::ready`. The
[guides](https://therealm-tech.github.io/fournil/operate/deploy/) take it from there.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0: see [LICENSE](LICENSE).
