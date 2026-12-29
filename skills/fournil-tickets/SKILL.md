---
name: fournil-tickets
description: Turn a change discussed with the user into Fournil tickets, through the fournil MCP server's tools. Use when the user asks to plan, split or file work for Fournil, or to create tickets or issues in a repository Fournil manages.
---

# Writing Fournil tickets

A coding agent implements each ticket with no one to ask but the issue: what is not written in
the ticket does not exist. Write it for a competent developer who knows the repository and
nothing about this conversation.

## Before creating anything

1. Call `list_projects` to see which repositories Fournil manages, grouped by project. A ticket
   goes to one of them, and may only depend on tickets of a repository that shares a project with
   its own.
2. Show the user the tickets you plan, with their repository and dependencies, and create them
   once the user agrees. An issue is published on the forge, to whoever reads the repository: put
   no secret in it, and nothing of this conversation the user would keep private.

## One ticket, one repository, one pull request

- A change spanning several repositories is one ticket per repository. Create the tickets that
  others need first, then pass the `id` `create_ticket` returned in `depends_on`.
- A ticket fits in one reviewable pull request. Split anything larger into tickets linked by
  `depends_on`, in the order they must merge.
- `depends_on` lists only the tickets that must be **merged** first, not related work. Fournil
  waits for each one to merge before starting the ticket. An issue that exists already is
  `<repository id>#<issue number>`, such as `github.com:acme/shop#12`.

## What a ticket says

- **Title**: the outcome, imperative and short: `Add a currency to prices`, not `Prices`.
- **Description**: why the change is needed, the context the agent cannot guess, and the
  constraints (APIs to keep, files not to touch, a library to use). Link to the documentation or
  the issues it relies on. Leave out how to implement it unless it is a constraint. Name no
  dependency in the text with `Depends-on:`: `depends_on` writes that line.
- **Acceptance criteria**: each one a fact a test or a command can check, stated as observable
  behaviour:
  - good: `GET /prices returns each price with an ISO 4217 currency code`
  - good: `task test passes, with a test for a price without a currency`
  - bad: `prices handle currencies well`, `the code is clean`, `it is fast`

  Cover the edge cases the user mentioned, and what must not change.

## When a call fails

- A refusal says what to correct. Correct it and call again.
- When the answer says the issue may have been opened, do not call again: have the user look on
  the forge first.

## After creating

Give the user the link of each ticket. Fournil does not start a ticket on its own: a maintainer
reads the issue, then starts it by setting the `fournil::ready` label. Fournil takes the most
urgent tickets first by the repository's priority labels, then in the order they were labelled.
