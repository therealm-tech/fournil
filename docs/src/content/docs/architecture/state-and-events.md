---
title: State and events
description: "Where state lives, and the event log Fournil appends to."
sidebar:
  order: 8
---

Fournil keeps no state of its own that a forge already holds: the label on an issue is a
ticket's state, and the event log is history, never replayed. A restart is an ordinary tick
([Recovering from a crash](/workflow/ticket-lifecycle/#recovering-from-a-crash)).

```mermaid
flowchart TB
  forges[("forges<br/>labels, pull requests, CI")] -->|"the state of every ticket"| puller["puller"]
  subgraph db["PostgreSQL"]
    artifacts[("artifact store<br/>manifests, bundles, transcripts")]
    log[("event log")]
    tables[("workspaces, models, budgets,<br/>stuck tickets reported")]
    leases[("runs' leases")]
    snapshots[("snapshot of the forges")]
    commands[("publisher's queue")]
    runs[("runs asked for")]
  end
  scheduler <-->|"start, cancel, how each stands"| runs
  runs <--> runner["runner"]
  puller -->|"replaced at each pass"| snapshots
  snapshots --> scheduler["scheduler"]
  scheduler <-->|"command, report"| commands
  commands <--> publisher["publisher"]
  artifacts -->|"what each run produced and spent"| scheduler
  scheduler -->|"append, history only"| log
  log -->|"index"| ui["web UI"]
  log -->|"events a person must act on"| notifier["notifier"]
  log <-->|"messages and who read them"| broker["broker"]
  tables <--> scheduler
  scheduler -->|"open, close"| leases
  scheduler -->|"open"| accesses[("accesses to the broker")]
  accesses -->|"who holds a token"| broker
  gateway["model gateway"] -->|"what the runs in flight use"| leases
```

## Stores

| Store | Owner | Holds | Truth for |
| --- | --- | --- | --- |
| forges | each forge | issues, labels, dependencies, pull requests, CI | the state of every ticket |
| event log | Fournil | a table of the database, one CloudEvents document per row, appended only | the history, the broker's messages and who read them included |
| artifact store | runner | tables of the database, per run: manifest, bundle, transcript | what an agent produced |
| database | Fournil | PostgreSQL: the migrations applied, the instance lock, held by the session of the scheduler at work, which pullers are alive and the workspaces each reads, and the UI's accounts, linked identities, API tokens, invitations and password resets, the tickets being opened through the API, workspaces, their members and projects, their repositories and the settings of each, model providers and forge connections with their sealed credentials, the repositories each connection reaches, defaults and profiles, the purges of deleted workspaces, the last `ticket.stuck` sent for each ticket, what the forges last said of each ticket, for the UI alone, the [snapshot](/architecture/components/#puller) the last pass took of each repository, for the scheduler, the [commands](/architecture/components/#the-publishers-queue) the publisher has left to do and its reports, the [runs asked for](/architecture/components/#the-runs-asked-for) and how each stands, what one not started yet starts from sealed, and the [leases](/architecture/model-gateway/#a-runs-lease) of the runs in flight, with what each used and reserved, and their [accesses to the broker](/architecture/broker/#grants-and-tokens) | which instance is active, which runs are going, who signs in to the UI, which workspace holds each repository and what it runs with, which blocked ticket was reported, what a run in flight may still spend |
| state directory | runner, publisher | the mirrors, the workspaces of the runs going, the publisher's clones | nothing: made again when missing |
| mirrors | runner | a clone, for each workspace, of every repository its runs read | nothing: fetched again before each run |
| operator configuration | the operator | the database and its password, the hosts a workspace may connect to, engines, the default quotas, the credentials key pair, the UI's super admin, login providers and email allowlist | what Fournil may do |
| repository | the project | conventions, test commands, skills, `mise.toml` | how the work is done |

## Costs

The scheduler's memory holds only what it has already done once: a spent cap or an ineligible issue
reported, a verdict posted, a run's end recorded. After a restart, such a report can go out again,
and a consumer counts a run's end once per `runId`; a verdict cannot, the forge holding its marker,
nor can `ticket.stuck`, which the database records.
A budget's day adds up the cost of the runs in the artifact store that started since midnight UTC,
each manifest recording the profile and the budget it counted against. A run with no price has no
budget, and counts in no day.

The event log carries the same costs, so it alone answers what each agent run cost, and so each
ticket, project or day. `run.started` opens the story of a ticket's run, naming the issue's title
and the profile and the budget it counts against, `profile` being `null` for the defaults and
`budgetId` for no budget, and `run.ended` closes the story of
every agent run, with the ticket, the role, how the run ended (`finished` with the outcome's name,
`budget_spent`, `cancelled`, `connection_unusable`, `timed_out`, `crashed`,
`tools_unavailable` when its repository's tools could not be prepared, or `interrupted` for a run that died with Fournil), its
`tokens` and its `costUsd`, null when its model has no price, and when it started and ended. A spent
budget is reported with `spentUsd` and `limitUsd`, and a spent day with the workspace, the id and
the name of its budget too. A run's cost is what
the model gateway counted when the runner closed it, so `costComplete` is true for every run that
ended. A run whose lease the runner could not close, and an interrupted run, are reported once the
scheduler settled the lease, with all they used, `costComplete` staying false for the interrupted
one. A run whose ticket is no longer tracked is reported the same way.
`run.started` is logged at the tick after the engine started, dated when it did, and never for a run
that did not start; it goes out twice when the database fails right after it.

## The event log

Each row of the log is one event in the
[CloudEvents](https://github.com/cloudevents/spec/blob/main/cloudevents/spec.md) envelope, in
structured JSON mode:

- `id` is a UUIDv7 minted when the event is stored.
- `type` is `tech.therealm.fournil.<entity>.<verb>`, a fact in the past tense. Each type is one
  variant of the closed type in [domain/src/event/catalogue.rs](https://github.com/therealm-tech/fournil/blob/main/domain/src/event/catalogue.rs),
  which is the catalogue of events.
- `source` is the component that emitted it: `/fournil/puller`, `/fournil/scheduler`,
  `/fournil/publisher` or `/fournil/broker`.
- `subject` is `ticket/<forge>:<path>#<issue>` for every event about one ticket, so the story of a
  ticket is a filter on `subject`; otherwise it names the day of a daily budget or the forge
  connection. The story of a run is a filter on `data.runId`.
- `correlationid` and `causationid` name the puller's pass that started the tick, from the
  [correlation
  extension](https://github.com/cloudevents/spec/blob/main/cloudevents/extensions/correlation.md):
  every event of one tick carries them, the publisher's included, so what one tick did is a filter
  too. A call to the broker starts a chain of its own.
- `traceparent` is the W3C trace context the event was created in, copied as is, and written only
  when there is one: Fournil exports no traces.
- `data` is camelCase, with the ids of the entities involved as top-level fields. An event that
  carries a ticket's state carries its `version`: the time of the snapshot it was observed or
  changed in, in microseconds, plus one for each move the scheduler made to the ticket in that
  tick. A later state always has a higher version, with no counter kept anywhere.

An event is appended once the forge has confirmed what it records, and only as history: the next
tick reads the state back from the forge, so no outbox is needed. The log is never replayed to
rebuild state: a person editing a label on the forge changes the state, and Fournil follows. The
broker's messages are history, not the state of a ticket: the broker reads them back from the log,
which is their only record. A NUL in what an agent wrote, which `jsonb` refuses, is stored as
U+FFFD. An append whose connection fails is tried once more under the same id, so an event the
database stored before the connection dropped is not stored twice.

An event type changes only by addition. A reader ignores the attributes and the fields it does
not know, and reads a type it does not know as unknown, which a consumer skips. Renaming or
removing a field, or changing its type or its meaning, makes a new type suffixed `.v2`, unless the
code reads both shapes: a process of an earlier build then cannot read the event. Each type
has a sample in [domain/fixtures/events](https://github.com/therealm-tech/fournil/tree/main/domain/fixtures/events) that a test reads with the
current code. The events stay within this repository, so no JSON Schema is published for them.

### Appending and reading

```mermaid
sequenceDiagram
  participant W as writer
  participant L as event_log
  participant R as reader

  R->>L: LISTEN
  R->>L: read after its position, until nothing is left
  W->>L: INSERT the document
  Note over L: triggers: one append at a time, then NOTIFY
  L-->>R: something was appended
  R->>L: read after its position
```

Any number of processes append at once. The `event_log` table gives each event a `seq`, its place in
the log, and a trigger holds an advisory lock from before the `seq` is drawn until the append
commits. The order of the log is thus the order of the commits: a reader that remembers the last
`seq` it read finds every later event after it, and never skips one that a slower writer was still
appending. No role of a component may change or delete a row, nor choose its `seq` ([Database
roles](/architecture/components/#database-roles)).

A transaction that goes on after its append, to clear what a run was handed or to commit what a
call to the broker posted or read, holds that lock until it ends. PostgreSQL ends it once it stays
idle a few seconds, so a scheduler or a broker cut off from the network between two of its
statements holds up the others no longer than that.

A second trigger notifies the channel `fournil_event_log`, with nothing in the notification: it
only tells the readers to look at the table. A reader also looks every five seconds, ten while it
reconnects, so one whose connection dropped misses nothing, and skips a document it cannot read.

Each reader keeps its own place:

| Reader | Its place | After a restart |
| --- | --- | --- |
| web UI | in memory | reads the whole log again into its [index](/architecture/web-ui/#the-event-log-index) |
| broker | none | reads what the call at hand needs, through [views](/architecture/broker/#a-replica-holds-nothing) of the log |
| notifier | in the database, `event_cursors` | [goes on](/architecture/components/#notifier) after the last event it took |
| `fournil messages`, `fournil events` | none | read the log once, whole |

`fournil events` [exports the log](/reference/command-line/#fournil-events) as JSONL, one document
per line.

## What the operator holds

Settings that widen what Fournil may do live only on the operator side, out of reach of any
repository and so of any agent. The repository holds how the work is done, never whether it may
be merged.
