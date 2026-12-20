---
title: Write tickets from your agent
description: "The fournil mcp server gives your agent the tools to file tickets, and the fournil-tickets skill says how to write them."
sidebar:
  order: 4
---

Your own coding agent, the one you discuss a change with, files it as Fournil tickets through two
pieces that work together:

- **`fournil mcp`, an MCP server**, gives the agent the tools: `list_projects`,
  `list_milestones` and `create_ticket`. It opens the issues itself and refuses a ticket it can
  tell is wrong, such as one with no acceptance criterion or a milestone that is not open.
- **The [fournil-tickets](https://github.com/therealm-tech/fournil/blob/main/skills/fournil-tickets/SKILL.md)
  skill** says how to use them: one ticket per repository and per pull request, testable
  acceptance criteria, the order the tickets merge in.

The server sends the skill to every client as its instructions, so an agent connected to
`fournil mcp` follows it with nothing else installed.

## Connect the server

`fournil mcp` speaks MCP on stdio, and works the projects of the
[configuration](/reference/configuration/) file it reads, with the forge credentials that file
names: it runs on a machine that holds them. Register it in your agent as a command, for
instance in Claude Code:

```sh
claude mcp add fournil -- fournil mcp --config-file /etc/fournil/fournil.toml
```

## Install the skill as well

The skill also works as a skill of its own: your agent then loads it as soon as you plan work,
before it calls the server. For all your projects, put it in `~/.agents/skills/`, which pi
and other agents read (Claude Code reads `~/.claude/skills/` instead):

```sh
mkdir -p ~/.agents/skills/fournil-tickets
```

```sh
curl -fsSL -o ~/.agents/skills/fournil-tickets/SKILL.md https://raw.githubusercontent.com/therealm-tech/fournil/main/skills/fournil-tickets/SKILL.md
```

For one project only, put it in that project's `.agents/skills/fournil-tickets/` instead.

What the server checks before it opens an issue is in
[Components](/architecture/components/#mcp-server-fournil-mcp).
