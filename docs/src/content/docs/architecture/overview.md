---
title: Overview
description: "What Fournil is, and how its components connect."
sidebar:
  order: 1
---

Fournil is a reconciler. On every tick it reads the issues and pull requests of the repositories it
manages, on GitHub and GitLab, decides the next step of each ticket, and takes
it. The forges are the source of truth for the state of the work. Fournil runs against a PostgreSQL
database, which holds the lock that keeps a single scheduler active and the history of
what it did. A coding agent writes the code in a sandbox that holds no forge credential; Fournil
publishes what the agent wrote, has another agent review it, and merges it when the gates pass.

Each [workspace](/workflow/workspaces/) connects its own forge accounts, and attaches the
repositories Fournil manages for it and those its agents only read, its context. A ticket is one issue of one repository and ends in one pull request there; a change that spans
repositories is several tickets linked by `Depends-on:`. An agent reads every repository that shares a [project](/workflow/workspaces/#projects) with its
ticket's, through local read-only mirrors.

```mermaid
flowchart TB
  forge["forges<br/>GitHub / GitLab"] <-->|"poll; push, PR, merge"| run["fournil standalone<br/>holds the forge credentials<br/>serves the web UI"]
  run -->|"starts: process, container or pod"| engine["engine: pi<br/>sandbox, no forge or model credential"]
  engine -->|"MCP over HTTP, run token"| run
  engine -->|"commits, transcript"| run
  run -->|"read, write"| store[("state directory<br/>mirrors, workspaces")]
  engine -->|"model API, run token"| gateway["model gateway"]
  gateway -->|"workspace credential"| models["model providers"]
  run -->|"instance lock, event log,<br/>artifact store, runs, their leases"| db[("PostgreSQL")]
  gateway -->|"check, reserve, charge"| db
  run -->|"outbound webhooks"| chat["Slack / Discord / Teams"]
  browser["browser or API client"] -->|"HTTPS"| run
```

Inside `fournil standalone`, the puller, the scheduler, the runner, the publisher, the
notifier, the broker and the web UI each have a part of the work: [Components](/architecture/components/)
draws them.

Each [execution mode](/operate/deploy/#pick-an-execution-mode) places these pieces
differently: [What runs where](/architecture/what-runs-where/) draws each one.

Where to change what Fournil does is the [configuration](/reference/configuration/), the
operator's; what each team runs and spends is its [workspace](/workflow/workspaces/)'s; how
the work is done is each repository's own, its `AGENTS.md`, skills and `mise.toml`.
