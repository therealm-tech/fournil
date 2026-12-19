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
  repository's own tools from its `mise.toml` before an agent runs.
- The [Claude Code](https://code.claude.com/docs/en/setup) CLI, `claude`, and a model provider
  credential for it in `ANTHROPIC_API_KEY` or `CLAUDE_CODE_OAUTH_TOKEN` (`claude setup-token`
  prints one).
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

[roles]
spec_check = { model = "claude-haiku-5-5" }
author = { model = "claude-opus-5-5" }
reviewer = { model = "claude-opus-5-5" }
# Makes the release commit and its note; the author's settings when unset.
releaser = { model = "claude-sonnet-5-5" }

[engines.claude_code]
# The variables of fournil's environment the agents receive: their only credential.
pass_env = ["CLAUDE_CODE_OAUTH_TOKEN"]

# Optional: what an agent works with. Each run gets a home of its own, empty unless `home`
# names a directory to copy it from, never the home of the account fournil runs as.
[runner]
home = "/etc/fournil/agent-home"
# Set in every run, over everything fournil sets.
env = { UV_CACHE_DIR = "/var/cache/fournil/uv" }
identity = { name = "fournil", email = "fournil@localhost" }
git = "git"
mise = "mise"
stop_grace = "10s"

[budgets]
# "usd" or "tokens": every amount below counts in it.
unit = "usd"
per_ticket = 10.0
# Covers one release run.
per_release = 5.0
attempts = 3
daily = 50.0
per_milestone = 200.0

[timing]
poll_interval = "1m"
ci_timeout = "1h"
reminder_interval = "24h"
# close_unanswered_after = "14d"
stuck_after = "7d"

[[webhooks]]
kind = "slack" # or "discord", "teams"
url_file = "/run/secrets/slack-webhook"
```

Only `state_dir`, `database.url`, `forges`, `projects`, `roles` and `budgets.per_ticket` are
required; the example
shows the other settings at their defaults or with typical values. An unknown setting is refused.

Budgets count in dollars or in tokens, never both. In tokens, every amount is a whole number and
`per_release` is required, as in:

```toml
[budgets]
unit = "tokens"
per_ticket = 2_000_000
per_release = 500_000
daily = 20_000_000
```

A budget in dollars refuses a model with no price for any role. `fournil run` reads `[budgets]`
again before each pass over the tickets, so a change applies from each ticket's next attempt; it
reads every other setting at start-up.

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
the ticket stands. It first applies the database migrations it lacks. Only one `fournil run` works
on a database at a time: a second one refuses to start.

`SIGTERM` or `SIGINT` stops it once the current tick has ended: it stops the agents still running,
and the next `fournil run` resumes their sessions.

### Writing tickets from your agent

`fournil mcp` serves ticket creation to your own coding agent over MCP, on stdio, in the projects
of the same configuration file. The ticket format
it expects is the [fournil-tickets](skills/fournil-tickets/SKILL.md) skill, which the server sends
to every client as its instructions.

To have it as a skill in Claude Code too, for all your projects:

```sh
mkdir -p ~/.claude/skills/fournil-tickets
```

```sh
curl -fsSL -o ~/.claude/skills/fournil-tickets/SKILL.md https://raw.githubusercontent.com/therealm-tech/fournil/main/skills/fournil-tickets/SKILL.md
```

For one project only, put it in that project's `.claude/skills/fournil-tickets/` instead.

### Preparing a repository for its releases

fournil makes the release commit, the tag and the forge release; your CI builds and publishes the
artifacts. For that, the repository needs:

- a CI job started by the tag `v<version>` that builds the artifacts and adds them to the existing
  release, `gh release upload v1.2.0 dist/*` on GitHub for instance, rather than creating one;
- optionally, its own release skill under `.claude/skills/`, or a word in its `CLAUDE.md`, saying
  how it releases. Without one, the agent follows the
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

`fournil ui` serves a read-only web UI: the board of a milestone and its live flow from the
queue to the merge, what waits on a person, the runs with their transcripts and costs, the
messages agents shared, the history, and the releases.
Its API is public: the reference is at `/docs` on the UI's own address. It reads the same configuration file as
`fournil run`, on the same machine, since it follows its event log and artifact store. It
reads the forges with the same credentials, once every `timing.poll_interval`, which adds to
what `fournil run` spends of their API quota.

People log in on their forge, and see the repositories they can read there. What an agent wrote,
its transcript and the messages it shared, shows only to people who can read every repository
it could read: its project's context included, on any forge. Give each forge an
OAuth client in the configuration file, its callback URL `<public URL>/auth/<forge>/callback`:

- **GitHub**: fournil's own App. In its settings, add the callback URL under *Callback URL*, and
  generate a client secret. The App asks for no scope and no extra permission: it reads who the
  person is with their token, and what they may read with its own installation, as it already
  does. *Request user authorization (OAuth) during installation* is not needed.
- **GitLab**: an OAuth application of the instance (*Admin area > Applications*, or a group's or
  a user's), confidential, with the callback URL as its redirect URI and the `read_user` scope
  only. The bot whose token fournil uses must see the members of every managed and context
project.

```toml
[ui.oauth.github]
client_id = "Iv23li..."
client_secret_file = "/run/secrets/github-oauth"
```

A forge with no OAuth client cannot be logged in to, so its repositories stay hidden. Logins
last eight hours. Draw a session key so that a restart keeps people logged in, and so that the UI
creates API tokens, which need it:

```sh
openssl rand -out /run/secrets/fournil-session.key 32
```

```sh
fournil ui --listen 0.0.0.0:8080 --public-url https://fournil.example.com
```

| Flag | Variable | Default | |
| --- | --- | --- | --- |
| `--listen` | `FOURNIL_UI_LISTEN` | `127.0.0.1:8080` | The address it listens on |
| `--public-url` | `FOURNIL_UI_PUBLIC_URL` | | The URL people reach it at; required with `--auth forge` |
| `--auth` | `FOURNIL_UI_AUTH` | `forge` | `none` shows everything to anyone, on a loopback address only, to requests for `localhost`, `127.0.0.1` or `[::1]` |
| `--session-key-file` | `FOURNIL_UI_SESSION_KEY_FILE` | a key drawn at start-up | The key signing session cookies and API tokens, at least 32 random bytes; without it, the UI creates no API token |
| `--allowed-origin` | `FOURNIL_UI_ALLOWED_ORIGINS` | | Origins, such as `https://dash.example.com`, whose pages may call the API with the person's session, but not create an API token |

Replacing the session key logs everyone out and voids every API token.

### Calling the API from a script

A script proves who it acts for with an API token, which reads what its person reads. Create one
in the UI, under *API tokens* next to your login: it covers the forges you are logged in to, so
log in to each forge it must cover first. It is shown once, and expires after 7, 30 or 90 days.
Send it in the `Authorization` header:

```sh
curl -H "Authorization: Bearer $FOURNIL_TOKEN" https://fournil.example.com/api/v1/repositories
```

Only the UI's own page creates tokens, and logging out revokes none. fournil keeps no list of
tokens. To refuse one before it expires, a leaked one for instance, read its id from the token
itself:

```sh
printf %s "$FOURNIL_TOKEN" | python3 -c 'import base64, json, sys; p = sys.stdin.read().strip().removeprefix("fournil_").split(".")[0]; print(json.loads(base64.urlsafe_b64decode(p + "=" * (-len(p) % 4)))["id"])'
```

Then list it in the configuration file and restart `fournil ui`, which refuses to start on an
id that is not a UUID:

```toml
[ui]
revoked_tokens = ["0193c4e2-7b5a-7c3e-9f1d-2a4b6c8d0e1f"]
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0: see [LICENSE](LICENSE).
