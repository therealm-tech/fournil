---
title: Write tickets from your agent
description: "fournil mcp and the fournil-tickets skill."
sidebar:
  order: 10
---

`fournil mcp` serves ticket creation to your own coding agent over MCP, on stdio, in the projects
of the same [configuration](/reference/configuration/) file. The ticket format
it expects is the [fournil-tickets](https://github.com/therealm-tech/fournil/blob/main/skills/fournil-tickets/SKILL.md) skill, which the server sends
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

What the server checks before it opens an issue is in
[Components](/architecture/components/#mcp-server-fournil-mcp).
