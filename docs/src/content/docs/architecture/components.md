---
title: Components
description: "The puller, the scheduler, the publisher, the reviewer, the notifier, the database and the MCP server."
sidebar:
  order: 2
---

`fournil standalone` serves the [web UI](/architecture/web-ui/) and runs a loop: each tick, the puller reads the forges, the scheduler decides, and the
other components act on what it decided. They talk only through events and ports, so any of them
can move to a process of its own without touching the others. The runner and the engine, which
start the agents, have a page of their own: [Runs](/architecture/runs/); so do the
[forge adapters](/architecture/forges/), the [broker](/architecture/broker/) and the
[web UI](/architecture/web-ui/).

```mermaid
flowchart TB
  forge["forges"] -->|"poll, conditional requests"| puller["puller"]
  puller -->|"observations"| scheduler["scheduler"]
  scheduler -->|"start, resume, cancel"| runner["runner"]
  reviewer["reviewer"] -->|"review run"| runner
  publisher["publisher"] -->|"release run"| runner
  runner -->|"process, container or pod"| engine["engine: pi"]
  engine -->|"MCP over HTTP, run token"| broker["broker"]
  engine -->|"bundle, manifest, transcript"| artifacts[("artifact store")]
  artifacts -->|"bundle"| publisher
  publisher -->|"push, PR, verdict, merge, release"| forge
  scheduler -->|"append"| events[("event log")]
  events -->|"events a person must act on"| notifier["notifier"]
  notifier -->|"outbound webhooks"| chat["Slack / Discord / Teams"]
```

Each tick runs in this order:

```mermaid
sequenceDiagram
  participant F as forges
  participant Pu as puller
  participant S as scheduler
  participant R as runner
  participant P as publisher
  participant L as event log
  participant N as notifier

  Pu->>F: conditional reads: issues, milestones, pull requests, CI
  F-->>Pu: changes, or 304 Not Modified
  Pu->>S: observations
  S->>R: list the runs still alive
  S->>F: set each ticket's next label
  S->>R: start, resume or cancel runs
  S->>P: publish, post a verdict, merge, release
  S->>L: append what it did
  L-->>N: events a person must act on
  N->>N: post to Slack, Discord or Teams
```

## Puller

Lists the open issues carrying a `fournil::*` label, their milestones, dependencies,
comments and pull requests, and turns them into observations. It uses conditional requests, so an
unchanged forge costs next to nothing in API quota. It never decides anything. A repository it
cannot read is reported unreachable, and an issue it cannot read unreadable: the scheduler leaves
their tickets as they are rather than taking them for untracked. A forge that rate-limits it is
skipped until the next tick.

## Scheduler

Owns the [ticket lifecycle](/workflow/ticket-lifecycle/). From the observations it computes the next
transition of each ticket and performs it, within the concurrency limit of each repository.
Exactly one scheduler is active at a time: the one whose `fournil standalone` holds the
[instance lock](#the-instance-lock). It keeps no state of its own: each tick, a ticket's
state is its label, its runs are the manifests in the artifact store since the ticket was last
set `ready`, and the runs alive are the runner's. It drives the publisher, the reviewer and the
release circuit through ports of its own, and records what it does in the event log, which the
notifier reads from. A run's end and cost go there too: the scheduler reports them from the
run's manifest once the runner no longer lists the run, for every run of each ticket it
advances and for a run it cancels; the release circuit reports those of release runs.

## Publisher

The only component that writes code to the forge: it fetches the bundle into its
own clone, checks it against the run's manifest, rebases it on the default branch, pushes the
branch `fournil/<issue>`, opens or updates the pull request, posts the reviewer's verdict,
rebases a branch that fell behind its default branch, enables native auto-merge once the
scheduler finds every gate passing, and runs the release circuit. It measures each pull request
(files and lines changed) for the scheduler's gates. Every one of these steps is idempotent: a
rebase replays the commits with their author dates as committer dates, so publishing the same
run onto the same base pushes the same commits, and a verdict comment carries the id of its
review run in a hidden marker, so posting that run's verdict again posts nothing.

## Reviewer

Runs the reviewer role through the runner, in a fresh session sharing nothing with
the author's, with read-only tools, in a workspace at the head of the base branch, with the diff
as input. It runs once CI is green; the scheduler reads its verdict in the run's manifest, and
the publisher posts it.

## Notifier

Subscribes to the events a person must act on (an agent's questions, a ticket
handed to a human, a spent budget, a stuck milestone, a release pull request to merge, a
published release) and posts them to chat webhooks: a text message to Slack and Discord, an
Adaptive Card to a Teams Workflows webhook, each with a link to the issue, the release pull
request or the release. It only sends: answers come back through the issue. A webhook URL is a
credential, read from a file, `https` only, never logged; the notifier follows no redirect.
Questions and reasons come from agents, so they are escaped for each platform, and Discord
messages allow no mention. An event of a type it does not know is skipped.

The notifier is best-effort. Every webhook gets the message even when another fails, and a
failed post is not retried; chat webhooks take no idempotency key, so an event delivered twice
is posted twice. The event stays in the log and the state on the issue.

## Database

[store-postgres](https://github.com/therealm-tech/fournil/tree/main/store-postgres) connects to the PostgreSQL database the
operator's `[database]` section names, its password read from a file, never from the URL. The
migrations are SQL files under [store-postgres/migrations](https://github.com/therealm-tech/fournil/tree/main/store-postgres/migrations), embedded in
the binary; `fournil standalone` and `fournil ui` apply those the database lacks before anything else,
and sqlx holds a lock of its own while it migrates, so two processes starting together migrate
once. The `Accounts` store holds the UI's accounts and every credential proving one, each query a
SQL file under [store-postgres/queries/accounts](https://github.com/therealm-tech/fournil/tree/main/store-postgres/queries/accounts).

## The instance lock

```mermaid
stateDiagram-v2
  state "held" as held
  state "lost" as lost
  state "refused" as refused
  [*] --> held : advisory lock taken after the migrations
  [*] --> refused : another instance holds it
  refused --> [*] : fournil standalone does not start
  held --> lost : a check fails or takes over five seconds
  lost --> held : a new connection takes the lock again
  note right of lost
    no tick and no run starts;
    runs already going go on
  end note
```

The instance lock is a PostgreSQL advisory lock, taken by `fournil standalone` right after the
migrations, on a connection of its own outside the pool. The lock belongs to that connection's
session, so it lasts exactly as long as the connection: an instance that crashes or loses the
network loses it once the server ends its session, and the next instance needs no cleanup. A
second `fournil standalone` on the same database finds the lock taken and refuses to start. A task
checks the connection every second; a check that fails, or takes longer than five seconds, marks
the lock lost. From then on the runner starts no run and no release run, and the reconcile loop
starts no tick; a tick under way finishes, its starts refused. Runs already going are not
stopped. The task opens a new connection every second until one takes the lock again, which
another instance may hold in the meantime, and the ticks and the starts resume once it does.

## MCP server (`fournil mcp`)

Exposes ticket creation to the user's own agent, with an
accompanying skill that enforces the ticket format: testable acceptance criteria, a milestone, and
a `Depends-on:` line when the ticket needs another one merged first. The skill splits a change
spanning repositories into one ticket per repository.

Its tools are `list_projects`, `list_milestones` and `create_ticket`. The skill guides what a
machine cannot judge, such as whether a criterion is testable; the server refuses what it can
check: a repository outside every project, a ticket with no acceptance criterion, a milestone that
is not open in the ticket's repository, a dependency outside the ticket's project, missing, or
closed without a merge. It opens the issue with no `fournil::*` label, and creates no milestone.
The skill is [skills/fournil-tickets/SKILL.md](https://github.com/therealm-tech/fournil/blob/main/skills/fournil-tickets/SKILL.md), compiled into
the binary and sent as the server's instructions to every client, so an agent gets the format
without installing anything; [Write tickets from your agent](/use/tickets-from-your-agent/)
says how to install it as a skill as well.
