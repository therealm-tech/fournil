---
name: fournil-tickets
description: Turn a change discussed with the user into fournil tickets, through the fournil MCP server's tools. Use when the user asks to plan, split or file work for fournil, or to create tickets, issues or a milestone's backlog in a repository fournil manages.
---

# Writing fournil tickets

A coding agent implements each ticket with no one to ask but the issue: what is not written in
the ticket does not exist. Write it for a competent developer who knows the repository and
nothing about this conversation.

## Before creating anything

1. Call `list_projects` to see which repositories fournil manages, grouped by project. A ticket
   goes to a managed repository, and may only depend on tickets of its own project.
2. Call `list_milestones` on each repository you will file in. A milestone's title is the
   version it releases, and fournil works on a repository's lowest open milestone first. If none
   fits, ask the user which one to use: you cannot create a milestone.
3. Show the user the tickets you plan, with their repository, milestone and dependencies, and
   create them once the user agrees.

## One ticket, one repository, one pull request

- A change spanning several repositories is one ticket per repository. Create the tickets that
  others need first, then pass the numbers `create_ticket` returned in `depends_on`.
- A ticket fits in one reviewable pull request. Split anything larger into tickets linked by
  `depends_on`, in the order they must merge.
- `depends_on` lists only the tickets that must be **merged** first, not related work. fournil
  waits for each one to merge before starting the ticket.

## What a ticket says

- **Title**: the outcome, imperative and short: `Add a currency to prices`, not `Prices`.
- **Description**: why the change is needed, the context the agent cannot guess, and the
  constraints (APIs to keep, files not to touch, a library to use). Link to the documentation or
  the issues it relies on. Leave out how to implement it unless it is a constraint.
- **Acceptance criteria**: each one a fact a test or a command can check, stated as observable
  behaviour:
  - good: `GET /prices returns each price with an ISO 4217 currency code`
  - good: `task test passes, with a test for a price without a currency`
  - bad: `prices handle currencies well`, `the code is clean`, `it is fast`
  Cover the edge cases the user mentioned, and what must not change.
- **Milestone**: an open milestone of the ticket's repository, by its exact title.

## After creating

Give the user the link of each ticket. fournil does not start a ticket on its own: a maintainer
starts it by setting the `fournil::ready` label on the issue.
