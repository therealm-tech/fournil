---
title: Web UI
description: "How fournil ui indexes the event log, reads the forges and serves its API and app."
sidebar:
  order: 9
---

The web UI, which `fournil standalone` serves from its own listener and `fournil ui` serves as a process of its own, shows what Fournil observed and did, per
workspace, and changes no ticket: every action it offers on the work is a link to the issue or
the pull request on the forge. What it changes is its own: accounts and workspaces.
It serves a public JSON API under `/api/v1`, its OpenAPI document at `/openapi.json` and its
reference at `/docs`, and a React single-page app, embedded in the binary, that reads only that
API. Its sources are the event log, which it indexes in memory at start-up and then follows as it
grows, for the history, the runs, their costs and the broker's messages; the artifact store, for
the transcripts; and the forge ports, for the current state of the tickets. It keeps no store of
its own. The API pushes what changes as server-sent events, so a page follows a running
transcript or the board without polling.

```mermaid
flowchart TB
  subgraph ui["web UI"]
    index["index of the event log,<br/>in memory"]
    snapshot["forges' snapshot,<br/>every poll_interval"]
    view["View: the workspace's bounds"]
    api["/api/v1, /openapi.json, /docs"]
    spa["React app, embedded"]
    index --> view
    snapshot --> view
    view --> api
  end
  log[("events.jsonl")] -->|"read whole, then follow every 500 ms"| index
  forges["forges"] -->|"tracked issues, milestones, pull requests, CI"| snapshot
  artifacts[("artifact store")] -->|"transcripts"| api
  db[("PostgreSQL")] -->|"accounts, workspaces, providers, profiles"| api
  spa -->|"JSON, server-sent events"| api
  browser["browser"] --> spa
  script["script with an API token"] --> api
```

## The event log index

The UI reads `events.jsonl` whole at start-up, then every half second reads the whole lines
appended since: a last line with no newline yet waits for its end, a line that does not read is
skipped, and a file shorter than what was read is read again from its start. Each line is kept
once, as written: its attributes, its data whatever its type, those it does not know included,
and the repository, ticket and run its data names. Beside it the index keeps what the answers
need: each run from its `run.started`, with the profile it counted against, and its latest
`run.ended`, which a restarted scheduler may record twice; for each ticket the title its latest
run started with, which the forge's own wins over while the workspace holds its repository, so
that a ticket closed before a restart keeps its title, the state its latest move left it in, its questions, the reason it
was handed to a person, its branch and pull request; who read each broker message; when each
milestone closed; and for each release, its pull request with how its note was written, its
publication, and why it was last reported stuck. A query filters references to that memory and builds the answer of the page
it returns only; a page of events stays put while the log grows by naming the newest event it
counts. A run's cost is the one its end recorded: its tokens, and its dollars, or `n/a` when its
model has no price. A sum of costs adds up the dollars of the runs with a price and the tokens of
all of them apart, never one into the other, and counts the runs with no price. A cost is partial
while a run it counts goes on or when a run ended before its engine reported what it spent. A `releaser` run has no
ticket: it shows with the version it releases, and stays out of what a milestone's tickets
spent. A ticket's profile is the one its counted label names while the forge tracks it, and the
one its latest run counted against once it does not: the forges are read for the labels of
tracked issues only, so a closed ticket keeps the profile it ran under.

## Reading the forges

The forges are read with Fournil's own credentials through the same adapters, every
`timing.poll_interval`, never for an API request: the tracked issues and the milestones of each
managed repository, the pull request of each tracked ticket that opened one, and for a ticket the
log knows that the forge no longer tracks, whether its issue merged, closed or merely lost its
label, until it is closed, with its pull request until that settles. For the releases, the
poll reads the body of each release pull request waiting for a merge, for the note between its
markers as a person may have edited it; the forge's release of each version the log says is
published, once, for its notes; the closed milestones above the latest version the forge
published, highest first until it finds one, which are the releases still to come; and the CI
of the default branch of each repository with an open milestone. A release's state comes from
the log, its releaser runs' spend from their `run.ended`. The checks of the next release are
the rules `fournil standalone` closes a milestone on, the grace delay counted from the poll that first
found the milestone complete. A forge that rate-limits the UI is left alone until the next
poll. A title read stays known while the UI runs, so a
merged ticket shows its title until a restart. A transcript is read from the run's engine state,
`runs/<run>/engine/sessions/*/<time>_<session>.jsonl` with the session its manifest names, and
every message becomes the input, the agent's text, a tool call or a tool result, as text the UI never
interprets. Each message of the update stream carries the position of the stream as its id, the
last event it went past and the transcript entries it sent, so a client reconnecting with
`Last-Event-ID` resumes where it left off; a heartbeat every 15 seconds says how recent the index
is.

## The single-page app

The single-page app lives in [ui/web/](https://github.com/therealm-tech/fournil/tree/main/ui/web): React and TypeScript, built by Vite into
`ui/web/dist`, which [ui/build.rs](https://github.com/therealm-tech/fournil/blob/main/ui/build.rs) embeds in the crate and
[ui/src/web.rs](https://github.com/therealm-tech/fournil/blob/main/ui/src/web.rs) serves for every path the API and the login flow do not answer,
`index.html` standing in for the client-side routes. Its types and zod schemas are generated from
the OpenAPI document, so every response is checked against the contract where it enters the app.
The pages of a workspace sit under `/w/<slug>`, and that slug, read once by the route, names the
workspace of every read; an earlier slug of a renamed workspace answers under the current one,
which replaces it in the address. `/` opens the workspace the browser used last, kept in its
local storage. TanStack Query caches the reads; one `EventSource` on the workspace's
`/api/v1/workspaces/<slug>/updates` invalidates them as events arrive and carries the transcript
of the run a page follows. Filters live in the URL query, so a view is a link. The app's pages
carry a strict Content Security Policy, `default-src 'self'` with no inline script, and its fonts are embedded, so it loads nothing from another origin. What agents and
people wrote (transcripts, messages, questions, titles) is rendered as text only, never as markup.
A release note is the one exception, read as Markdown by a renderer of the app's own that builds
headings, lists, paragraphs, code, bold and links as React elements, never HTML, and makes a link
only of an `http` or `https` URL: the few constructs a note uses, with no dependency to trust.
Files under `/assets/` are named after a hash of their content and cached for a year; `index.html`
is revalidated on every load.
