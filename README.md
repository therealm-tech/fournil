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

### Writing tickets from your agent

`fournil mcp` serves ticket creation to your own coding agent over MCP, on stdio. The ticket format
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

`fournil ui` serves a read-only web UI: the board of a milestone, what waits on a person, the
runs with their transcripts and costs, the messages agents shared, the history and the releases.
Its API is public: the reference is at `/docs` on the UI's own address. It reads the same configuration file as
`fournil run`, on the same machine, since it follows its event log and artifact store.

People log in on their forge. Give each forge an OAuth client in the configuration file: on
GitHub, the client of fournil's own App, with `<public URL>/auth/<forge>/callback` as its
callback URL; on GitLab, an OAuth application of the instance with the `read_user` scope and the
same callback.

```toml
[ui.oauth.github]
client_id = "Iv23li..."
client_secret_file = "/run/secrets/github-oauth"
```

```sh
fournil ui --listen 0.0.0.0:8080 --public-url https://fournil.example.com
```

| Flag | Variable | Default | |
| --- | --- | --- | --- |
| `--listen` | `FOURNIL_UI_LISTEN` | `127.0.0.1:8080` | The address it listens on |
| `--public-url` | `FOURNIL_UI_PUBLIC_URL` | | The URL people reach it at; required with `--auth forge` |
| `--auth` | `FOURNIL_UI_AUTH` | `forge` | `none` shows everything to anyone, on a loopback address only |
| `--session-key-file` | `FOURNIL_UI_SESSION_KEY_FILE` | a key drawn at start-up | The key signing session cookies, at least 32 random bytes |
| `--allowed-origin` | `FOURNIL_UI_ALLOWED_ORIGINS` | | Origins whose pages may call the API from a browser |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0: see [LICENSE](LICENSE).
