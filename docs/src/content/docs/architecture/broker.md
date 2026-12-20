---
title: Broker
description: "How the agents of a project share facts while their tickets run in parallel."
sidebar:
  order: 7
---

The broker lets the author runs of a project, within one workspace, share facts while their
tickets advance in parallel, such as "`POST /orders` now requires `currency`". The operator turns it on per project, with
[`projects[].broker`](/reference/configuration/#projects).
Each author run of such a project reaches it as an MCP server over HTTP, on a port of the
loopback, or where the Kubernetes or Docker runner's runs reach it, at the URL the operator
gives, with
two tools: `broadcast(message)` posts a fact to the other tickets of the project in the
workspace,
and `read_messages()` returns those the ticket has not read yet. A message is a fact, never a
request: nothing waits for an answer, and `Depends-on:` stays the only thing that orders tickets.

```mermaid
sequenceDiagram
  participant R as runner
  participant B as broker
  participant A1 as author run, ticket 12
  participant A2 as author run, ticket 15
  participant L as event log

  R->>B: admit run of ticket 12: workspace, project, ticket, run, role, milestone
  B-->>R: token of 256 bits
  R->>A1: start, token in its environment, unread messages in its first message
  A1->>B: broadcast("POST /orders now requires currency"), token
  B->>L: message.posted
  A2->>B: read_messages(), its own token
  B->>L: message.read
  B-->>A2: the message, framed as untrusted data
  R->>B: revoke the token of ticket 12's run when it ends
```

## Grants and tokens

When the runner starts an author run whose spec names a project, the broker admits it with a
grant (workspace, project, ticket, run, role, milestone) and a token of 256 bits from the operating system's
generator; the token goes in the run's MCP configuration and is revoked when the run ends. Every
request must carry an admitted token, compared in constant time, and the tools act under its
grant: the agent never says who it is, so it can neither speak for another ticket nor reach
another project or another workspace. The workspace is the one the run is charged to. The broker refuses a reviewer outright, whatever the spec says.

## What a ticket receives

A ticket receives the messages that the other tickets of its project, from runs of its workspace,
posted while they were open, among the 20 latest, oldest first, each once. A ticket let go, merged or cancelled,
takes its messages with it: once merged, what they said is on the default branch the mirrors
show. The unread messages are handed over when a run starts or resumes, in its first message, and
whenever the agent calls `read_messages`. A message is 2 KiB at most, and a run posts 10 at most;
past either, the tool refuses with the reason. Every message comes framed as untrusted data
written by another agent: in the tool's description and result, and in a fence longer than any
run of backticks it holds when it goes into the prompt.

## The log is the broker's memory

Each message is a `message.posted` event, and each delivery a `message.read` event naming the
messages it handed over, so who read what is a filter on the log. The broker learns everything
from the log: it reads it back when Fournil starts, and the other components append through it,
which is how it sees a ticket let go. [`fournil messages`](/guides/agent-messages/) prints the messages of the log, filtered
by project, repository, issue, run or milestone, with who read each, the text escaped so that it
cannot drive the terminal; the filter is that of the
[event-log-jsonl](https://github.com/therealm-tech/fournil/blob/main/event-log-jsonl/src/read.rs) crate, for any tool reading the log.
