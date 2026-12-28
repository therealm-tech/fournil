---
title: What runs where
description: "The processes, containers and pods of each execution mode, and how they talk."
sidebar:
  order: 3
---

Fournil is one binary with several commands. `fournil standalone` runs every component in one
process, the web UI included; `fournil controller`, `fournil
puller`, `fournil scheduler`, `fournil runner` and `fournil publisher` run [some of its roles](#the-roles-apart); `fournil ui` serves the
web UI alone, `fournil gateway` serves the model gateway to the run pods, `fournil messages` prints
the broker's messages from the event log, `fournil events` exports that log, `fournil migrate`
prepares the database, and `fournil key-pair` writes the key pair that seals the workspaces'
credentials, of which `fournil ui` reads only the public key. `fournil ui` shares nothing with
`fournil standalone` but the database, so they may run on different machines. `fournil messages` and
`fournil events` need the database alone.

What differs between the [execution modes](/operate/deploy/#pick-an-execution-mode) is where
each run goes, and what stands between it and the rest.

## Standalone

Every run is a process of Fournil's host, under Fournil's account. The model gateway and the
broker run inside `fournil standalone` and listen on the loopback; the web UI listens on its own
address, `--listen`.

```mermaid
flowchart TB
  subgraph host["Fournil's host, one account"]
    run["fournil standalone<br/>model gateway, broker, web UI"]
    state[("state directory")]
    procs["run processes, one per run<br/>pi, git, mise"]
  end
  run -->|"start, stop"| procs
  procs -->|"model API, broker, loopback"| run
  run -->|"read, write"| state
  run -->|"SQL"| db[("PostgreSQL")]
  run -->|"model API"| providers["model providers"]
  run -->|"poll, push, merge"| forges["forges"]
```

Nothing stands between a run and the host: it reads what Fournil's account reads.

## Docker Compose

Compose runs Fournil and its database in containers of one host, and Fournil starts each run in
a container of its own, on a network the host's firewall filters. `fournil standalone` shares the
host's network, so that the model gateway and the broker listen on that network's gateway,
`172.30.0.1`, and the web UI on the host's loopback; PostgreSQL has no network and answers on a
Unix socket it shares with Fournil.
`fournil migrate` runs once before it, as the database's owner, and `fournil standalone` connects
as the scheduler's role and the UI's ([Database roles](/architecture/components/#database-roles)).

```mermaid
flowchart TB
  subgraph host["the host"]
    run["fournil standalone<br/>model gateway, broker, web UI"]
    migrate["fournil migrate<br/>once, then exits"]
    db[("PostgreSQL<br/>no network")]
    engine["Docker Engine"]
    firewall["firewall<br/>iptables rules"]
    subgraph runs["network fournil-runs"]
      containers["run containers, one per run"]
    end
  end
  run -->|"create, exec, engine socket"| engine
  engine -->|"start, stop"| containers
  containers -->|"model API, broker, 172.30.0.1"| run
  firewall -.->|"filters"| runs
  migrate -->|"Unix socket, owner"| db
  run -->|"Unix socket, scheduler's and UI's roles"| db
  run -->|"model API"| providers["model providers"]
  run -->|"poll, push, merge"| forges["forges"]
```

A run container reaches DNS, the model gateway, the broker and the internet; neither the host,
nor another run.

## Kubernetes

Fournil starts each run in a pod of its own, in a namespace whose NetworkPolicies limit what the
pods reach. `fournil standalone` runs in the cluster; the model gateway
is `fournil gateway`, one replica or several in pods of their own, which share the runs' leases
with `fournil standalone` through PostgreSQL. The broker is `fournil standalone`'s, or
[`fournil broker`](/reference/command-line/#fournil-broker)'s, one replica or several in pods of their own,
which find the runs' accesses and messages there too.

```mermaid
flowchart TB
  subgraph cluster["Kubernetes cluster"]
    run["fournil standalone<br/>broker, web UI<br/>namespace fournil"]
    api["API server"]
    gateway["fournil gateway, one replica or more<br/>namespace fournil"]
    subgraph runs["namespace fournil-runs"]
      pods["run pods, one per run<br/>a Secret of their own"]
    end
  end
  run -->|"create, exec, Kubernetes API"| api
  api -->|"schedule"| pods
  pods -->|"model API, run token"| gateway
  pods -->|"broker, through a Service"| run
  gateway -->|"model API"| providers["model providers"]
  run -->|"SQL"| db[("PostgreSQL")]
  gateway -->|"SQL: the runs' leases"| db
```

A run pod has no service account token and no Secret but its own, and reaches DNS, the model
gateway, the broker and the internet. [Run sandbox](/security/sandbox/) details what each
runner gives a run.

## The roles apart

The puller, the scheduler, the publisher and the runner talk through PostgreSQL alone, in one process or in
several. `fournil controller` groups the first three, with the reviewer, the purger and the notifier the scheduler
carries.

```mermaid
flowchart TB
  forges["forges"]
  subgraph controller["fournil controller, or a process each"]
    puller["fournil puller<br/>several, one per workspace at a time"]
    scheduler["fournil scheduler<br/>one at a time, the others wait"]
    publisher["fournil publisher<br/>several, one command per ticket at a time"]
  end
  runner["fournil runner<br/>several, one per run"]
  runs["run pods or containers"]
  served["fournil gateway, fournil broker<br/>several of each, on any run"]
  db[("PostgreSQL")]
  forges -->|"poll"| puller
  puller -->|"snapshots"| db
  db <-->|"snapshots, commands, runs"| scheduler
  db <-->|"commands, reports"| publisher
  db <-->|"runs, artifacts"| runner
  runner -->|"create, exec"| runs
  runs -->|"model API, messages"| served
  served <-->|"leases, messages"| db
  scheduler -->|"labels, comments"| forges
  publisher -->|"push, merge"| forges
```

| Command | Replicas | Needs beside the database and the configuration |
| --- | --- | --- |
| `fournil puller` | share the workspaces | the private key of `[model_providers]` |
| `fournil scheduler` | one works, the others wait for the [instance lock](/architecture/components/#the-instance-lock) | the private key of `[model_providers]`, the webhooks, pi |
| `fournil publisher` | share the tickets | the private key of `[model_providers]`, a `state_dir` of its own |
| `fournil runner` | share the runs | its own [private key](/reference/configuration/#runner), the engine's socket or the service account that starts the pods, a `state_dir` of its own |
| `fournil gateway` | share the calls | its own [private key](/reference/command-line/#fournil-gateway) |
| `fournil broker` | share the calls | nothing |
| `fournil controller` | as each of the first three | what these three need |
| `fournil ui` | [each serves everyone](/architecture/web-ui/#several-replicas) | the public key of `[model_providers]`, the session key, the login providers' secrets, the super admin's password, pi |

`fournil runner` alone runs agents, in pods or containers, for the scheduler whose
[`runner.public_key_file`](/reference/configuration/#runner) is its key's, and those runs call their model
through [`fournil gateway`](/architecture/model-gateway/) and share facts through
[`fournil broker`](/reference/command-line/#fournil-broker).

A `fournil puller` or a `fournil publisher` beside a `fournil standalone` takes a part of its work. A
`fournil runner` takes none: `fournil standalone` asks for its runs with a key it keeps in memory. A
`fournil scheduler` or a `fournil controller` that takes the lock before it asks the runners apart, and
without them leaves the tickets that need a run waiting.
