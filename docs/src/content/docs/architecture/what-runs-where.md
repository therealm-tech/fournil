---
title: What runs where
description: "The processes, containers and pods of each execution mode, and how they talk."
sidebar:
  order: 3
---

Fournil is one binary with several commands. `fournil standalone` runs every component in one
process, the web UI included, and is the only command that decides the work; `fournil publisher` does on the
forges what it decided, beside its own publisher; `fournil ui` serves the
web UI alone, `fournil gateway` serves the model gateway to the run pods, `fournil mcp` serves
ticket creation to a person's agent, `fournil messages` prints the broker's messages from the event
log, `fournil events` exports that log, `fournil migrate` prepares the database, and `fournil
key-pair` writes the key pair that seals the model credentials, of which `fournil ui` reads only the
public key and `fournil standalone` both. `fournil ui` shares nothing with `fournil standalone` but
the database, so they may run on different machines.
`fournil messages` and `fournil events` need the database alone. `fournil mcp` runs where a person's
agent does, with the configuration and the forge credentials.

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
pods reach. `fournil standalone` runs in the cluster, or beside it with a kubeconfig; the model gateway
is `fournil gateway`, one replica or several in pods of their own, which share the runs' leases
with `fournil standalone` through PostgreSQL.

```mermaid
flowchart TB
  run["fournil standalone<br/>broker, web UI"]
  subgraph cluster["Kubernetes cluster"]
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
