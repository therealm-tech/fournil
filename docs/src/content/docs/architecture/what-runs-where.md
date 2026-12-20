---
title: What runs where
description: "The processes, containers and pods of each execution mode, and how they talk."
sidebar:
  order: 3
---

Fournil is one binary with five commands. `fournil run` is the reconciler and the only command
that acts on the work; `fournil ui` and `fournil mcp` read and serve, `fournil gateway` serves
the model gateway to the run pods, and `fournil messages` prints the broker's messages from the
event log. `fournil ui` reads the state directory `fournil run` writes, so they run on the same
machine, and both use the same database. `fournil mcp` runs where a person's agent does, with
the configuration and the forge credentials.

What differs between the [execution modes](/operate/deploy/#pick-an-execution-mode) is where
each run goes, and what stands between it and the rest.

## Standalone

Every run is a process of Fournil's host, under Fournil's account. The model gateway and the
broker run inside `fournil run` and listen on the loopback.

```mermaid
flowchart TB
  subgraph host["Fournil's host, one account"]
    run["fournil run<br/>model gateway, broker"]
    ui["fournil ui"]
    state[("state directory")]
    procs["run processes, one per run<br/>pi, git, mise"]
  end
  run -->|"start, stop"| procs
  procs -->|"model API, broker, loopback"| run
  run -->|"read, append"| state
  ui -->|"read"| state
  run -->|"SQL"| db[("PostgreSQL")]
  ui -->|"SQL"| db
  run -->|"model API"| providers["model providers"]
  run -->|"poll, push, merge"| forges["forges"]
```

Nothing stands between a run and the host: it reads what Fournil's account reads.

## Docker Compose

Compose runs Fournil and its database in containers of one host, and Fournil starts each run in
a container of its own, on a network the host's firewall filters. `fournil run` and `fournil ui`
share the host's network, so that the model gateway and the broker listen on that network's
gateway, `172.30.0.1`; PostgreSQL has no network and answers on a Unix socket the two share.

```mermaid
flowchart TB
  subgraph host["the host"]
    run["fournil run<br/>model gateway, broker"]
    ui["fournil ui"]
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
  run -->|"Unix socket"| db
  ui -->|"Unix socket"| db
  run -->|"model API"| providers["model providers"]
  run -->|"poll, push, merge"| forges["forges"]
```

A run container reaches DNS, the model gateway, the broker and the internet; neither the host,
nor another run.

## Kubernetes

Fournil starts each run in a pod of its own, in a namespace whose NetworkPolicies limit what the
pods reach. `fournil run` runs in the cluster, or beside it with a kubeconfig; the model gateway
is `fournil gateway`, a pod of its own that `fournil run` drives with a control token.

```mermaid
flowchart TB
  run["fournil run<br/>broker"]
  ui["fournil ui"]
  subgraph cluster["Kubernetes cluster"]
    api["API server"]
    gateway["fournil gateway<br/>namespace fournil"]
    subgraph runs["namespace fournil-runs"]
      pods["run pods, one per run<br/>a Secret of their own"]
    end
  end
  run -->|"create, exec, Kubernetes API"| api
  api -->|"schedule"| pods
  pods -->|"model API, run token"| gateway
  run -->|"control API, token"| gateway
  pods -->|"broker, through a Service"| run
  gateway -->|"model API"| providers["model providers"]
  run -->|"SQL"| db[("PostgreSQL")]
  ui -->|"SQL"| db
```

A run pod has no service account token and no Secret but its own, and reaches DNS, the model
gateway, the broker and the internet. [Run sandbox](/security/sandbox/) details what each
runner gives a run.
