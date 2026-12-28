---
title: Broker
description: "How the agents whose tickets share a project share facts while their tickets run in parallel."
sidebar:
  order: 7
---

The broker lets the author runs of the tickets that share a
[project](/workflow/workspaces/#projects), within one workspace, share facts while they
advance in parallel, such as "`POST /orders` now requires `currency`". Each author run reaches it as an MCP server over HTTP, on a port of the
loopback, or where the Kubernetes or Docker runner's runs reach it, at the URL the operator
gives. `fournil standalone` serves it, or [`fournil broker`](/reference/command-line/#fournil-broker), one
replica or several. It has
two tools: `broadcast(message)` posts a fact to the other tickets of the ticket's
projects, and `read_messages()` returns those the ticket has not read yet. A message is a fact, never a
request: nothing waits for an answer, and `Depends-on:` stays the only thing that orders tickets.

```mermaid
sequenceDiagram
  participant S as scheduler
  participant D as PostgreSQL
  participant A1 as author run, ticket 12
  participant A2 as author run, ticket 15
  participant B as broker, any replica

  S->>D: access of ticket 12's run: workspace, projects, SHA-256 of its token
  S->>D: the run asked for, its token sealed to the runner
  D-->>A1: started by a runner, token in its environment, unread messages in its first message
  A1->>B: broadcast("POST /orders now requires currency"), token
  B->>D: is the token one of a run in flight?
  B->>D: message.posted
  A2->>B: read_messages(), its own token
  B->>D: message.read
  B-->>A2: the message, framed as untrusted data
  Note over D: the end of ticket 12's run, once recorded, closes its access
```

## Grants and tokens

Before the scheduler asks for an author run, it opens the run's access in the database: its grant
(workspace, projects, ticket, run) and the SHA-256 of a token of 256 bits from the operating system's
generator. The token itself is sealed to the runner with the rest of
[what the run starts from](/architecture/components/#the-runs-asked-for), and goes in the run's MCP
configuration. Every request must carry the token of a run asked for that has not ended: the access
opens nothing before the run is asked for, and nothing from the moment its end is recorded, or a call to
stop it: a message under way then is either logged before, or refused. The tools
act under the grant:
the agent never says who it is, so it can neither speak for another ticket nor reach a project
its repository is not in, or another workspace. The projects are those the ticket's repository is in
when the run is asked for, and stay the run's until it ends. The workspace is the one the run is charged to. Only an author
run is given an access.

## What a ticket receives

A ticket receives the messages that the other tickets of its projects, from runs of its workspace,
posted while they were open: the 20 latest of each project, oldest first. A message goes to every project of the ticket that posts it, and
reaches a ticket that shares several of them once. A ticket let go, merged or cancelled,
takes its messages with it: once merged, what they said is on the default branch the mirrors
show. The unread messages are handed over when a run starts or resumes, in its first message, and
whenever the agent calls `read_messages`. Those of the first message are kept with the access, and the
log says they were read once the engine has started: a run that never starts leaves them unread for
the ticket's next one. A message is 2 KiB at most, and a run posts 10 at most;
past either, the tool refuses with the reason. Every message comes framed as untrusted data
written by another agent: in the tool's description and result, and in a fence longer than any
run of backticks it holds when it goes into the prompt.

## The log is the broker's memory

Each message is a `message.posted` event, and each delivery a `message.read` event naming the
messages it handed over, so who read what is a filter on the log. When the broker cannot read the
log, it refuses the call.
[`fournil messages`](/use/agent-messages/) prints the messages of the log, filtered by project,
repository, issue or run, with who read each, the text escaped so that it cannot drive the terminal.

## A replica holds nothing

A replica keeps no session, no message and no access: it looks each token up, and reads the messages
from the database, at each call. A trigger of the log keeps those a run can still receive in a table of
their own, the 20 latest of each ticket in each project until the ticket is let go, so that a call costs
the same however long the history is. A run's requests can go through any replica, one after
the other, and a message posted through one is read through another. Two calls of one run take turns in
the database, whatever the replicas, so that a run never posts more than it may and is never handed a
message twice. A replica answers at most four calls of a run at once, and holds at most 64 connections
from one address, the loopback aside.

A delivery is logged before it is answered: a message is handed over at most once, and a run that hangs up
before the answer does not get it again.

The broker is what the runs reach, so its [database role](/architecture/components/#database-roles) reaches
no table: only views, which show the accesses of the runs in flight and the
messages of their projects, and take nothing but a message or a reading in the name of one of these
runs, its own ticket and its own projects. The database checks each one, its size and the number of messages
of its run included.
