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
then merged. When a milestone closes, fournil prepares its release with the repository's own
`scripts/release.sh` and opens the release pull request; once a person merges it, fournil tags it and
publishes the release.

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

### Reading what the agents told each other

In a project whose operator configuration sets `broker: true`, the agents working on its tickets
share facts with one another, such as a contract that changes, and every message lands in the
event log. To read them, with who read each:

```sh
fournil messages --state-dir /var/lib/fournil --project shop
```

`--repository`, `--issue`, `--run` and `--milestone` narrow it down, and `--format json` prints
the events themselves, one per line.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0: see [LICENSE](LICENSE).
