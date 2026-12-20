---
title: Overview
description: "What Fournil is, and how its components connect."
sidebar:
  order: 1
---

Fournil is a reconciler. On every tick it reads the issues, milestones and pull requests of the
repositories it manages, on one or more GitHub and GitLab forges, decides the next step of each
ticket, and takes it. The forges are the source of truth for the state of the work. Fournil runs
against a PostgreSQL database, which holds the lock that keeps a single `fournil run` active. A
coding agent writes the code in a
sandbox that holds no forge credential; Fournil publishes what the agent wrote, has another agent
review it, merges it when the gates pass, and ships a release when a milestone closes.

The operator groups repositories into projects, micro-services sharing a context for instance. A
ticket is one issue of one repository and ends in one pull request there; a change that spans
repositories is several tickets linked by `Depends-on:`. An agent reads every repository of its
project that its workspace holds, and the project's context repositories, through local
read-only mirrors.

```mermaid
flowchart LR
  user["user's own agent"] -->|"MCP, stdio"| mcp["fournil mcp"]
  mcp -->|"create issues"| forge["forges<br/>GitHub / GitLab"]

  subgraph core["fournil run: operator side, holds forge credentials"]
    puller["puller"] -->|"observations"| scheduler["scheduler"]
    scheduler -->|"start, resume, cancel"| runner["runner"]
    publisher["publisher"]
    reviewer["reviewer"]
    notifier["notifier"]
    broker["broker"]
  end

  subgraph sandbox["sandbox: no forge or model credential"]
    engine["engine<br/>pi"]
  end

  gateway["model gateway<br/>fournil gateway, or in fournil run for local runs"]

  forge -->|"poll, conditional requests"| puller
  runner -->|"process, container or pod, workspace at base commit"| engine
  runner -->|"fetch before each run"| mirrors[("mirrors")]
  mirrors -->|"read-only, catalogue"| engine
  engine -->|"MCP over HTTP, run token"| broker
  engine -->|"bundle, manifest, transcript"| artifacts[("artifact store")]
  artifacts -->|"bundle"| publisher
  publisher -->|"push, PR, verdict, merge, release"| forge
  reviewer -->|"review run"| runner
  publisher -->|"release run"| runner
  notifier -->|"outbound webhooks"| chat["Slack / Discord / Teams"]
  core -->|"append"| events[("event log")]
  core -->|"migrations, instance lock"| database[("PostgreSQL")]

  browser["browser or API client"] -->|"HTTPS"| ui["fournil ui"]
  events -->|"index, follow"| ui
  artifacts -->|"transcripts"| ui
  ui -->|"ticket state"| forge
  ui -->|"accounts, workspaces, credentials"| database
  ui -->|"OAuth, OpenID Connect"| providers["login providers"]
  ui -->|"list models, to prove a credential"| models["model providers<br/>Anthropic / OpenAI-compatible"]
  runner -->|"open, usage, close"| gateway
  engine -->|"provider API, run token"| gateway
  gateway -->|"workspace credential"| models
```

## What runs where

Fournil is one binary with five commands. `fournil run` is the reconciler and the only command
that acts on the work; `fournil ui` and `fournil mcp` read and serve, `fournil gateway` serves
the model gateway to the run pods, and `fournil messages` prints the broker's messages from the
event log. `fournil ui` reads the state directory
`fournil run` writes, so they run on the same machine, and both use the same database. The agents run in a sandbox the
runner starts: a process of the same host under the local runner, a container of its own on the
same host under the Docker runner, a pod of its own under the Kubernetes runner. The operator
picks one.

```mermaid
flowchart TB
  subgraph host["Fournil's host"]
    run["fournil run"]
    ui["fournil ui"]
    state[("state directory<br/>event log, artifact store, mirrors, clones")]
    local["run processes<br/>local runner"]
    containers["run containers, one per run<br/>Docker runner"]
  end
  subgraph cluster["Kubernetes cluster, with the Kubernetes runner"]
    pods["run pods<br/>one per run"]
    gateway["fournil gateway"]
  end
  laptop["a person's agent"] -->|"stdio"| mcp["fournil mcp"]
  run -->|"read, append"| state
  ui -->|"read"| state
  run -->|"start, stop"| local
  run -->|"exec through the engine's socket"| containers
  run -->|"exec through the API"| pods
  pods -->|"model API, run token"| gateway
  run -->|"control API"| gateway
  run -->|"instance lock"| db[("PostgreSQL")]
  ui -->|"accounts, workspaces"| db
  run -->|"poll, push, merge"| forges["forges"]
  ui -->|"poll"| forges
  mcp -->|"create issues"| forges
```

Where to change what Fournil does is the [configuration](/reference/configuration/), the
operator's; what each team runs and spends is its [workspace](/architecture/workspaces/)'s; how
the work is done is each repository's own, its `AGENTS.md`, skills and `mise.toml`.
