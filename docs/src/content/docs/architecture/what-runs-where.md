---
title: What runs where
description: "The processes, containers and pods of each execution mode, and how they talk."
sidebar:
  order: 3
---

Fournil is one binary with several commands. `fournil standalone` runs every component in one
process; the others run [some of its roles](#the-roles-apart) each, and talk through PostgreSQL alone,
so they may run on different machines. The [execution mode](/operate/deploy/#pick-an-execution-mode)
decides which commands run, where each run goes, and what stands between it and the rest:

| | [Standalone](#standalone) | [Docker Compose](#docker-compose) | [Kubernetes](#kubernetes) |
| --- | --- | --- | --- |
| Puller, scheduler, publisher | `fournil standalone` | `fournil controller` | `fournil puller`, `fournil scheduler`, `fournil publisher` |
| Runner | `fournil standalone` | `fournil runner` | `fournil runner` |
| Model gateway | `fournil standalone` | `fournil gateway` | `fournil gateway` |
| Broker | `fournil standalone` | `fournil broker` | `fournil broker` |
| Web UI | `fournil standalone` | `fournil ui` | `fournil ui` |
| Replicas | one at work | one of each | as many of each as the operator chooses |
| Each run | processes | a container, and one for an author's commands | a pod, with a container for an author's commands |

In every mode, `fournil migrate` prepares the database before the rest starts. `fournil key-pair` writes
a key pair, `fournil messages` prints the broker's messages from the event log, and `fournil events`
exports that log: the last two need the database alone.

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

Compose runs each component in a container of one host, with their database, and `fournil runner`
starts each run in a container of its own, on a network the host's firewall filters. The model gateway
and the broker share the host's network, to listen on the gateway of the runs', `172.30.0.1`; so does
the runner, to check that no run reaches the host. `fournil controller` and `fournil ui` have a network
each, and the web UI is published on the host's loopback. PostgreSQL has no network: it answers on a
Unix socket Fournil's services share, each connecting as
[its component's role](/architecture/components/#database-roles). `fournil migrate` runs once before
them, as the database's owner.

```mermaid
flowchart TB
  subgraph host["the host"]
    ui["fournil ui"]
    controller["fournil controller<br/>puller, scheduler, publisher"]
    runner["fournil runner"]
    gateway["fournil gateway<br/>172.30.0.1:7080"]
    broker["fournil broker<br/>172.30.0.1:7070"]
    db[("PostgreSQL<br/>no network")]
    engine["Docker Engine"]
    firewall["firewall<br/>iptables rules"]
    subgraph runs["network fournil-runs"]
      containers["run containers, one per run"]
    end
  end
  runner -->|"create, exec, engine socket"| engine
  engine -->|"start, stop"| containers
  containers -->|"model API"| gateway
  containers -->|"MCP"| broker
  firewall -.->|"filters"| runs
  ui & controller & runner & gateway & broker -->|"Unix socket, a role each"| db
  gateway -->|"model API"| providers["model providers"]
  controller -->|"poll, push, merge"| forges["forges"]
  runner -->|"fetch"| forges
```

A run container reaches DNS, the model gateway, the broker and the internet; neither the host,
nor another run.

Each service mounts the secrets it reads and no other:

| Service | Secrets | Also holds |
| --- | --- | --- |
| `controller` | the scheduler's password, the private key of the workspaces' credentials | its state |
| `runner` | the runner's password and private key | the engine's socket, its state |
| `gateway` | the gateway's password and private key | |
| `broker` | the broker's password | |
| `ui` | the UI's password, the session key, the super admin's password | |
| `migrate` | the owner's password, and those of the roles it creates | |
| `postgres` | the owner's password | the database |

## Kubernetes

Each component runs in pods of its own, one replica or several, in the namespace `fournil`, and
`fournil runner` starts each run in a pod of another namespace, whose NetworkPolicies limit what the
pods reach. The puller, the scheduler and the publisher are a process each, so that each has the
database role of its own component.

```mermaid
flowchart TB
  ingress["ingress"]
  subgraph cluster["Kubernetes cluster"]
    subgraph fns["namespace fournil, replicas of each"]
      ui["fournil ui"]
      deciders["fournil puller<br/>fournil scheduler<br/>fournil publisher"]
      runner["fournil runner<br/>the only service account token"]
      gateway["fournil gateway"]
      broker["fournil broker"]
    end
    api["API server"]
    subgraph runs["namespace fournil-runs"]
      pods["run pods, one per run<br/>a Secret of their own"]
    end
  end
  ingress --> ui
  runner -->|"create, exec"| api
  api -->|"schedule"| pods
  pods -->|"model API, through a Service"| gateway
  pods -->|"MCP, through a Service"| broker
  ui & deciders & runner & gateway & broker -->|"SQL, a role each"| db[("PostgreSQL")]
  gateway -->|"model API"| providers["model providers"]
  deciders -->|"poll, push, merge"| forges["forges"]
  runner -->|"fetch"| forges
```

Each component mounts a Secret of its own, `fournil-<component>`, with the same secrets as in
[Docker Compose](#docker-compose), and reads the public keys in the ConfigMap of the configuration: the puller, the scheduler and the publisher each hold their own role's
password and the private key of the workspaces' credentials.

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
| `fournil scheduler` | one works, the others wait for the [instance lock](/architecture/components/#the-instance-lock) | the private key of `[model_providers]`, pi |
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
