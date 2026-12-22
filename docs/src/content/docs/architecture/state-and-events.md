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
  forges[("forges<br/>labels, pull requests, CI, releases")] -->|"the state of every ticket"| scheduler["scheduler"]
  artifacts[("artifact store<br/>manifests, bundles, transcripts")] -->|"what each run produced and spent"| scheduler
  runner["runner"] -->|"the runs alive"| scheduler
  scheduler -->|"append, history only"| log[("event log<br/>events.jsonl")]
  log -->|"index"| ui["web UI"]
  log -->|"broker messages, read back at start"| broker["broker"]
  db[("PostgreSQL")] -->|"workspaces, their models and budgets"| scheduler
```

## Stores

| Store | Owner | Holds | Truth for |
| --- | --- | --- | --- |
| forges | each forge | issues, labels, milestones, dependencies, pull requests, CI, releases | the state of every ticket |
| event log | Fournil | `events.jsonl` in the state directory, one CloudEvents document per line, appended only | the history, the broker's messages and who read them included |
| artifact store | runner, publisher | per run: bundle, manifest, transcript | what an agent produced |
| database | Fournil | PostgreSQL: the migrations applied, the instance lock, held by the session of `fournil standalone`, and the UI's accounts, linked identities, API tokens, invitations and password resets, workspaces, their members and repositories, model providers and forge connections with their sealed credentials, defaults and profiles, and the purges of deleted workspaces | which instance is active, who signs in to the UI, which workspace holds each repository and what it runs with |
| mirrors | runner | a clone of every repository each project reads | nothing: fetched again before each run |
| operator configuration | the operator | the database and its password, forges and their credentials, projects and their context, trusted authors, auto-merge, auto-release, sensitive paths, engines, the model credentials key pair, the UI's super admin, login providers and email allowlist | what Fournil may do |
| repository | the project | conventions, test commands, skills, its release skill, `mise.toml` | how the work is done |

## Costs

The scheduler's memory holds only what it has already done once: a stuck milestone, a spent
cap or an ineligible issue reported, a verdict posted, a run's end recorded. After a restart, such
a report can go out again, and a consumer counts a run's end once per `runId`; a verdict cannot,
the forge holding its marker.
The daily and per-milestone caps add up the cost of the runs in the artifact store, since
midnight UTC for the daily cap and across the milestone's tickets for the other, each manifest
recording the milestone of its ticket and the profile it counted against. They count in their
budget's unit; in dollars, a run with no price counts nothing.

The event log carries the same costs, so it alone answers what each agent run cost, and so each
ticket, milestone, project or day. `run.started` opens the story of a ticket's run, naming the
issue's title and the profile it counts against, `null` for the defaults, and
`run.ended` closes the story of every agent run, with the ticket, the role, the milestone, how the
run ended (`finished` with the outcome's name,
`budget_spent`, `cancelled`, `crashed`, or `interrupted` for a run that died with Fournil), its
`tokens` and its `costUsd`, null when its model has no price, and when it started and ended. A
spent budget or cap is reported with its `unit`, what was `spent` and the `limit`. A run's cost is
what the model gateway counted when the runner closed it, so `costComplete` is true for every
run that ended; a run whose gateway cannot be closed, and an interrupted run, record what the
gateway had counted when the runner last read it.

A release run has no ticket and no ticket manifest: its `release.json` records its repository,
version, workspace and start, and nothing the caps count. The release circuit reports its
`run.ended` once the runner returns it, from the publisher, with no `issue`, the version it releases as its
`milestone`, and the release as its subject. A release run the runner could not start spent
nothing and has none.

## The event log

Each line of the log is one event in the [CloudEvents](https://github.com/cloudevents/spec/blob/main/cloudevents/spec.md)
envelope, in structured JSON mode:

- `id` is a UUIDv7 the log mints when it stores the event.
- `type` is `tech.therealm.fournil.<entity>.<verb>`, a fact in the past tense. Each type is one
  variant of the closed type in [domain/src/event/catalogue.rs](https://github.com/therealm-tech/fournil/blob/main/domain/src/event/catalogue.rs),
  which is the catalogue of events.
- `source` is the component that emitted it: `/fournil/puller`, `/fournil/scheduler`,
  `/fournil/publisher` or `/fournil/broker`.
- `subject` is `ticket/<forge>:<path>#<issue>` for every event about one ticket, so the story of
  a ticket is a filter on `subject`; otherwise it names the milestone, the release, the day of a
  daily budget, the branch or the forge connection. The story of a run is a filter on `data.runId`.
- `correlationid` and `causationid` name the puller's pass that started the tick, from the
  [correlation extension](https://github.com/cloudevents/spec/blob/main/cloudevents/extensions/correlation.md):
  every event of one tick carries them, the publisher's and the release circuit's included, so
  what one tick did is a filter too. A call to the broker starts a chain of its own.
- `traceparent` is the W3C trace context the event was created in, copied as is, and written only
  when there is one: Fournil exports no traces.
- `data` is camelCase, with the ids of the entities involved as top-level fields. An event that
  carries a ticket's state carries its `version`: the time of the snapshot it was observed or
  changed in, in microseconds, plus one for each move the scheduler made to the ticket in that
  tick. A later state always has a higher version, with no counter kept anywhere.

An event is appended once the forge has confirmed what it records, and only as history: the next
tick reads the state back from the forge, so no outbox is needed. A line a crash left unfinished
is ended before the next event is appended, so it never corrupts the lines after it. The log is
never replayed to rebuild state: a person editing a label on the forge changes the state, and
Fournil follows. The broker's messages are history, not the state of a ticket: the broker reads
them back from the log, which is their only record.

An event type changes only by addition. A reader ignores the attributes and the fields it does
not know, and reads a type it does not know as unknown, which a consumer skips. Renaming or
removing a field, or changing its type or its meaning, makes a new type suffixed `.v2`. Each type
has a sample in [domain/fixtures/events](https://github.com/therealm-tech/fournil/tree/main/domain/fixtures/events) that a test reads with the
current code. The events stay within this repository, so no JSON Schema is published for them.

## What the operator holds

Settings that widen what Fournil may do live only on the operator side, out of reach of any
repository and so of any agent. The repository holds how the work is done, never whether it may
be merged.
