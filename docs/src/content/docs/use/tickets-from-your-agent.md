---
title: Write tickets from your agent
description: "Connect your coding agent to Fournil over MCP, and have it open the tickets you discussed."
sidebar:
  order: 4
---

The agent you discuss a change with can open its tickets. `fournil mcp`, an MCP server your agent
starts on your machine, gives it two tools:

| Tool | What it does |
| --- | --- |
| `list_projects` | Lists the repositories your workspace manages, by project. |
| `create_ticket` | Opens an issue in one of them: a title, a description, acceptance criteria and the tickets it depends on. |

The server also sends the agent
[the guide to writing tickets](https://github.com/therealm-tech/fournil/blob/main/skills/fournil-tickets/SKILL.md):
one ticket per repository and per pull request, criteria a test can check, the order they merge in.

It holds an API token and no forge credential: Fournil opens the issue through the workspace's
[forge connection](/workflow/forge-connections/). It starts nothing: a maintainer reads the issue
on the forge, then sets [`fournil::ready`](/workflow/ticket-lifecycle/).

## Connect your agent

1. Install the `fournil` binary on your machine:

   ```sh
   cargo install --locked --git https://github.com/therealm-tech/fournil fournil
   ```

2. In the UI, under *API tokens*, create a token for the workspace with *May create tickets*
   ticked. It takes the member role or more there.

3. Save the token in a file only you can read. This waits for you to paste it, then press Enter
   and Ctrl-D:

   ```sh
   mkdir -p ~/.config/fournil && (umask 077 && cat > ~/.config/fournil/token)
   ```

4. Register the server in your agent as a command, with the address of the UI. In Claude Code:

   ```sh
   claude mcp add fournil -- fournil mcp --url https://fournil.example.com --token-file ~/.config/fournil/token
   ```

   An agent configured by a JSON file takes the same command, with the token file's absolute path:

   ```json
   {
     "mcpServers": {
       "fournil": {
         "command": "fournil",
         "args": ["mcp", "--url", "https://fournil.example.com", "--token-file", "/home/ada/.config/fournil/token"]
       }
     }
   }
   ```

A token reaches one workspace: for another, register a second server under another name.

:::caution[An issue is published]
Whoever reads the repository reads the ticket. Have the agent show you a ticket before it opens it:
what it read elsewhere can end up in the text.
:::

## What is refused

Fournil opens nothing, and tells the agent why, when:

- the workspace does not manage the repository;
- the ticket has no title or no acceptance criterion;
- a dependency is of a repository that shares no project with the ticket's, does not exist, or was
  closed without a merge;
- a line of the text starts with `Depends-on:`, which would set a dependency nobody checked;
- on GitLab, a line of the text is a quick action, such as `/label`;
- the title is over 255 characters or on several lines, the ticket over 60,000 characters or 20
  dependencies, or the text holds a control character.

When the forge fails while it opens the issue, the agent is told that the issue may be there: look on
the forge before you ask again.

If the repository takes [only issues opened by](/use/workspaces/#repositories) some accounts, add the
account of the forge connection: the issue is opened in its name.

A script opens a ticket with the same call:
[Call the API from a script](/use/api/#open-a-ticket).
