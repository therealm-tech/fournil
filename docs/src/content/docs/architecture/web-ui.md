---
title: Web UI
description: "How fournil ui indexes the event log, reads what the forges said and serves its API and app."
sidebar:
  order: 9
---

The web UI, which `fournil standalone` serves from its own listener and `fournil ui` serves as a process of its own, shows what Fournil observed and did, per
workspace, and changes no ticket: every action it offers on the work is a link to the issue or
the pull request on the forge. What it changes is its own: accounts and workspaces. Its API opens a
ticket by asking [the publisher](/architecture/components/#tickets-opened-through-the-api).
It serves a public JSON API under `/api/v1`, its OpenAPI document at `/openapi.json` and its
reference at `/docs`, and a React single-page app, embedded in the binary, that reads only that
API. Its sources are the event log, which it indexes in memory at start-up and then follows as it
grows, for the history, the runs, their costs and the broker's messages; the artifact store, for
the transcripts; and what the forges last said of the tickets. All three are in the database. It calls no forge
about them, and cannot open the credentials of the workspaces'
[forge connections](/workflow/forge-connections/). The API pushes what changes as server-sent events, so a page follows a running
transcript or the board without polling.

```mermaid
flowchart TB
  subgraph ui["web UI"]
    index["index of the event log,<br/>in memory"]
    snapshot["what the forges said,<br/>in memory"]
    view["View: the workspace's bounds"]
    api["/api/v1, /openapi.json, /docs"]
    spa["React app, embedded"]
    index --> view
    snapshot --> view
    view --> api
  end
  db -->|"event log: read whole, then followed"| index
  forges["forges"] -->|"every poll_interval"| puller["puller"]
  puller -->|"titles, states, pull requests, CI"| db
  db -->|"after each pass"| snapshot
  db -->|"artifact store: transcripts"| api
  db[("PostgreSQL")] -->|"accounts, workspaces, providers, profiles"| api
  spa -->|"JSON, server-sent events"| api
  browser["browser"] --> spa
  api -->|"tickets to open"| db
  script["script, or fournil mcp,<br/>with an API token"] --> api
```

## The event log index

The UI reads the [event log](/architecture/state-and-events/#appending-and-reading) whole at
start-up, then what is appended as soon as the database notifies it. A document that does not read
is skipped. Each event is kept once, as written: its attributes, its data whatever its type, those
it does not know included, and the repository, ticket and run its data names. Beside it the index
keeps what the answers need: each run from its `run.started`, with the profile it counted against,
and its latest `run.ended`, which a restarted scheduler may record twice; for each ticket the title
its latest run started with, which the forge's own wins over while the workspace holds its
repository, so that a ticket closed before a restart keeps its title, the state its latest move left
it in, its questions, the reason it was handed to a person, the alert that it is blocked for too
long, dropped once it leaves `blocked`, its branch and pull request; and who read each broker message. A query filters references to that memory and builds the answer of the
page it returns only; a page of events stays put while the log grows by naming the newest event it
counts. A run's cost is the one its end recorded: its tokens, and its dollars, or `n/a` when its
model has no price. A sum of costs adds up the dollars of the runs with a price and the tokens of
all of them apart, never one into the other, and counts the runs with no price. A cost is partial
while a run it counts goes on or when a run ended before its engine reported what it spent. A
ticket's profile is the one its counted label names while the forge tracks it, and the one its
latest run counted against once it does not: the forges are read for the labels of tracked issues
only, so a closed ticket keeps the profile it ran under.

## What the forges said

The puller alone reads the forges, and [keeps](/architecture/components/#puller) what they
say of each ticket in the database. Every second the UI looks there for a new pass and, when there is
one, reads every ticket again into memory, so that no API request waits for a forge nor for that
read. A workspace is shown the tickets of the repositories it holds, as a pass read them since it
holds them, and no other.

Between two passes, one `timing.poll_interval` apart, a state the scheduler moved a ticket to wins
over the one the forge said before: the event log carries the move with the time of the pass it
followed. A pass that was already reading when the label moved may bring the earlier state back,
until the one after it. When every puller stops, the UI goes on showing
its last pass.

## Several replicas

A replica of the UI keeps nothing another one needs. The index and what the forges said are copies
of the database, which each replica reads for itself, so two of them may show an event or a pass a
second apart; an update stream resumes on any of them, since its position names an event of the log.
A session is a cookie each checks with the same key, against the account and the logouts in the
database. The limits on failed logins and on credential checks are
[counted there too](/architecture/design-decisions/#the-uis-limits-are-counted-in-the-database).
No replica calls the forges to show the tickets: more of them cost none of the forges' quota.

A replica holds, beside its role's password in the database:

- the public key credentials are sealed to, never the private one;
- the session key;
- the login providers' client secrets;
- the super admin's password, whose file it reads as it starts and drops once the account is written.

The configuration may name files a replica does not have, such as the private key: it opens none of
them. What the configuration itself holds, [`runner.env`](/reference/configuration/) included, is in
its memory: a secret does not go there.

## Transcripts and updates

A transcript is read from the [artifact store](/architecture/runs/#artifact-store), the file
`sessions/*/<time>_<session>.jsonl` with the session the run's manifest names, from where the last
read stopped, and every message becomes the input, the agent's text, a tool call or a tool result, as text the UI never
interprets. Each message of the update stream carries the position of the stream as its id, the last
event it went past and the transcript entries it sent, so a client reconnecting with `Last-Event-ID`
resumes where it left off; a heartbeat every 15 seconds says how recent the index is.

## The single-page app

The single-page app lives in [ui/web/](https://github.com/therealm-tech/fournil/tree/main/ui/web):
React and TypeScript, built by Vite into `ui/web/dist`, which
[ui/build.rs](https://github.com/therealm-tech/fournil/blob/main/ui/build.rs) embeds in the crate
and [ui/src/web.rs](https://github.com/therealm-tech/fournil/blob/main/ui/src/web.rs) serves for
every path the API and the login flow do not answer, `index.html` standing in for the client-side
routes. Its types and zod schemas are generated from the OpenAPI document, so every response is
checked against the contract where it enters the app. The pages of a workspace sit under
`/w/<slug>`, and that slug, read once by the route, names the workspace of every read; an earlier
slug of a renamed workspace answers under the current one, which replaces it in the address. `/`
opens the workspace the browser used last, kept in its local storage. TanStack Query caches the
reads; one `EventSource` on the workspace's `/api/v1/workspaces/<slug>/updates` invalidates them as
events arrive and carries the transcript of the run a page follows. Filters live in the URL query,
so a view is a link. The app's pages carry a strict Content Security Policy, `default-src 'self'`
with no inline script, and its fonts are embedded, so it loads nothing from another origin. What
agents and people wrote (transcripts, messages, questions, titles) is rendered as text only, never
as markup. Files under `/assets/` are named after a hash of their content and cached for a year;
`index.html` is revalidated on every load.
