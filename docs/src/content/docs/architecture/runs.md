---
title: Runs
description: "How a runner prepares a workspace, starts the engine, and hands back what the agent wrote."
sidebar:
  order: 4
---

A run is one agent working on one ticket, in one role. Three choices make it, each separate from the
others: the **runner** decides where the agent runs, a process of Fournil's host, a container of its
own on a Docker host, or a Kubernetes pod; the **engine** decides which agent runs, pi; the
**model**, from the ticket's [plan](/workflow/models-and-budgets/#the-models-and-budget-of-a-run),
which model it calls. What the agent can reach from there is the [run sandbox](/security/sandbox/).

```mermaid
flowchart TB
  subgraph operator["fournil standalone: holds the forge credentials"]
    scheduler["scheduler"] -->|"start: role, ticket, model, budget, session"| asked[("PostgreSQL<br/>the runs asked for")]
    asked -->|"claim"| runner["runner"]
    runner -->|"fetch before each run"| mirrors[("mirrors")]
    broker["broker"]
  end
  gateway["model gateway<br/>opens the workspace's credential"]
  leases[("PostgreSQL<br/>the runs' leases")]
  subgraph sandbox["sandbox: a process, a container or a pod, no forge credential"]
    engine["engine: pi"] -->|"tools"| workspace[("workspace<br/>ticket's repository at its base commit")]
    engine -->|"read-only"| copies[("mirror copies<br/>catalogue.json")]
  end
  runner -->|"prepare, then start"| engine
  mirrors -->|"copy"| copies
  engine -->|"outcome"| runner
  engine -->|"MCP over HTTP, run token<br/>author runs"| broker
  engine -->|"model API, run token"| gateway
  scheduler -->|"open a run's lease"| leases
  scheduler -->|"open an author run's access"| accesses[("PostgreSQL<br/>accesses to the broker")]
  accesses -->|"check the token"| broker
  runner -->|"usage, close"| leases
  gateway -->|"check, reserve, charge"| leases
  gateway -->|"the workspace's credential"| model["model provider"]
  runner -->|"manifest, bundle, transcript"| artifacts[("artifact store")]
  artifacts -->|"result"| scheduler
```

## Runner

Where an agent runs: it prepares a workspace at the ticket's base commit, starts the
engine in it, and records in the [runs asked for](/architecture/components/#the-runs-asked-for)
that it started, then that it ended. When the engine ends, the runner writes the run's manifest
to the artifact store, with the bundle of the commits on top of the base commit after a `done`:
the scheduler reads a run's result there. The manifest is written before `start` returns and
names the run's session as soon as the engine reports it; a run is recorded as ended only
once its final manifest is written. A stop, on a cancel, a spent budget or Fournil shutting down, can
land before the runner has read all the engine printed: once the engine is killed, the runner reads
what is left of its output, for a second at most, so that the run keeps the session named there, when the engine's state holds it.
Only the author works on a branch, `fournil/<issue>`; the spec check
and the reviewer get their commit detached. A run that resumes a session starts from the files of
that session alone, which the engine names (`Engine::holds_session`), read from the artifact
store, where the latest run that has some of them left them: the transcript, and nothing the engine loads as configuration or
code, which that run's agent could have written there for every later run of the ticket to load.
A session the store has no file of cannot be resumed, nor one a run charged to another workspace
held, nor one whose run read a repository or the messages of a project the ticket
[no longer shares](/workflow/workspaces/#projects). Before it starts the engine, the runner writes the files the engine asks for into the run's
engine state. The scheduler hands it the run's access to its model, a base URL of the
[model gateway](/architecture/model-gateway/) and a token of the run's own, and no credential.
While the run goes on, the runner follows what the gateway counts the run used, saves it in the
manifest, and stops the run once it spends its budget or the day it shares, if it has one, since
the engine does not stop by itself. Once the engine ends, it closes the run's lease, whose token
the gateway refuses from then on, and records what the gateway counted, whatever
the run printed; a run that crashed once the gateway refused it a call on its spent budget ends
as having spent it. A close that fails for a while is tried twice again; when the lease still
cannot be closed, the run keeps what was last counted, and the scheduler closes the lease and
corrects the manifest at its next pass over the tickets, before the ticket's
[next run](/architecture/model-gateway/#a-runs-lease) starts.

## Mirrors

The runner also keeps a local mirror of every repository that shares a
[project](/workflow/workspaces/#projects) with the ticket's, managed or as context. Each workspace has its own mirror of a repository, named after its whole path and fetched
through the workspace's connection, so that none reads what another's credential fetched. The copy a
run gets holds only what the mirror's branches and tags reach. The runner fetches the mirrors before
each run, which fails if one cannot be fetched, records their heads in the manifest, and hands
the workspace the mirrors directory, read-only, with a catalogue of each repository's name,
description, default branch and head, `catalogue.json`. Each mirror is a bare repository whose
default branch sits at the head the scheduler gave. The agent clones from there what it needs;
only the ticket's repository goes into the bundle.

## Engine

Which agent runs: it receives a role (spec check, author, reviewer), the ticket, the model, a budget
in dollars or in tokens and, to continue a conversation, a session to resume. It returns a stream of
events and one structured outcome, and says which models have a price:

| Role | Outcomes |
| --- | --- |
| spec check | `ready`, `needs_input{questions}` |
| author | `done{summary}`, `needs_input{questions}`, `nothing_to_do{reason}`, `flaky{reason}`, `failed{reason}` |
| reviewer | `approve`, `request_changes{comments}`, `needs_human{reason}` |

An engine builds the command the runner starts and reads the lines it prints; it runs nothing
itself. It reads a run's lines with a reader of that run's own, which keeps what earlier lines said:
the agent's last message. It reports no usage: the agent's commands run as the engine's user and can
write to its output, so nothing a run prints says what it used. The
[model gateway](/architecture/model-gateway/) counts that instead.

## pi

The engine is [pi](https://github.com/earendil-works/pi), run as `pi --mode json`, the version
Fournil's [`mise.toml`](https://github.com/therealm-tech/fournil/blob/main/mise.toml) pins. Each run gets its own agent directory in the
run's directory (`--agent-dir`): its settings, its MCP servers and its session, which is its transcript. The
session is named after the run (`--session-id`). pi looks a session id up among the sessions of
the working directory only, and each run has a workspace of its own, so a run that resumes a
session forks it into its own (`--fork <session>`), which carries the whole conversation over.
The session is one file, `sessions/run/<time>_<session>.jsonl`, and it is all a resumed
run gets of the agent directory before it: pi trusts that directory, so an `AGENTS.md`
or a `settings.json` left there would be loaded, and a `models.json` would send the
run's requests, and its gateway token, to another endpoint. A session id that could name a path
holds no file, since `--fork` reads a session from a path. What pi would restore from a session,
its model, tools and thinking level, the resumed run sets itself: `--model`, `--tools`, and
`--thinking medium`, pi's default, unless the model's name carries a level. Every run is given its
session directory (`--session-dir`), since pi obeys the `sessionDir` of a branch's
`.pi/settings.json` even when told not to trust the branch.

pi reads its context files from its agent directory, from the directory it runs in, the checkout's root, and from the
directories above it, never from those below: in each, the first of `AGENTS.override.md`,
`AGENTS.md`, `AGENTS.MD`, `CLAUDE.md` and `CLAUDE.MD`. The default
[sensitive paths](/reference/configuration/#sensitive_paths) hold all five at any depth, since an
agent can read one of a subdirectory with its tools.

`PI_OFFLINE` keeps pi from calling pi.dev, and
`NODE_DISABLE_COMPILE_CACHE` from loading code from a directory its agent writes in. The message goes on standard input; the role's instructions go through
`--append-system-prompt`, and end with the JSON schema of the role's outcome. pi has no
schema-constrained output: the agent ends with a last message holding its outcome as a JSON object
in a `json` fence, which the engine reads back into the domain's outcome types and refuses when it
does not match.

The run's `models.json` sends pi to the model gateway: Anthropic's built-in provider gets the
gateway's base URL, and an endpoint's model is declared under a provider of Fournil's own whose
base URL is the gateway's, with the API of `OpenAI`. An Anthropic model has a price when pi's
catalogue gives it one, its cache rates and the tiers of a long request included: at start-up,
the engine asks pi in RPC mode for the models a placeholder Anthropic key reaches
(`get_available_models`), and a model it does not list, or lists with no price, gets a cost of
`n/a`; an endpoint's model has the input and output prices its provider declares, a cache read
or write costing what an input does. pi has no spending cap, in dollars or in tokens. pi exits
with 0 even when a run was aborted:
`agent_settled` ends the run, and the stop reason of the agent's last message says whether it
finished, hit the model's output limit or failed on an error.

## What each role loads

| Role | Tools | Loads from the repository | Its tools prepared |
| --- | --- | --- | --- |
| spec check | `read`, `grep`, `find`, `ls` | nothing | none |
| author | read-only tools, `bash`, `edit`, `write` | the context files and `.agents/skills`, from its working branch | yes |
| reviewer | `read`, `grep`, `find`, `ls` | nothing | none |

The spec check and the reviewer get the read-only tools, `read`, `grep`, `find` and `ls`, and run
with `--no-context-files --no-skills --no-extensions --no-mcp --no-approve`: nothing the branch
they read declares reaches them, and nothing of it runs for them. The author gets `bash`, `edit` and `write` on
top, and follows the repository's context files and its `.agents/skills`, which are text. It runs with
`--no-approve --no-extensions -e builtin:mcp`, so its pi loads nothing the branch declares under
`.pi/`: an extension or an MCP server there would run beside the run's tokens, and its settings would
go over Fournil's. pi asks no one before a tool call. With an agent directory of
its own, pi reads no login of the operator's account: its key is the run's gateway token. The
model is set per role, by the ticket's plan.

The run's MCP servers are written to `mcp.json` in its agent directory: none, or for an author
run the broker alone, its endpoint and an `Authorization` header that
pi reads from `FOURNIL_BROKER_TOKEN` in its environment, so the run's token is never written to
disk. Its tools are exposed `direct`, declared to the model like the built-in ones;
the system prompt says when to use them, and the message ends with the messages the ticket has
not read.

## Artifact store

Holds, per run, the git bundle of the agent's commits, the manifest (base commit, session, cost,
outcome, and for a review the commit it judged) and the files of its session, the transcript, behind the `ArtifactStore` port. Its adapter,
[store-postgres](https://github.com/therealm-tech/fournil/blob/main/store-postgres/src/artifacts.rs),
keeps them in three tables of the database:

| Table | A row |
| --- | --- |
| `run_manifests` | a run: its manifest as JSON, its ticket and its start |
| `run_bundles` | a part of a run's bundle |
| `run_state` | a part of a file of its session, and where it starts in the file |

A part is 1 MiB at most, so neither Fournil nor the database's client ever holds a whole bundle in
memory. A bundle over 512 MiB is refused, and the run ends as crashed, saying so; a session over
256 MiB is refused too, and unless a part of it was recorded, the manifest names the session
the run resumed instead, or none, and the next run starts from there. A
session is one file, and the runner stores eight at most, whatever an agent adds. Erasing a run's
manifest erases the rest.

While a run goes on under the local runner, the runner stores its session whole once the engine
wrote it, then what it gained every second, or half a minute after a write the store could not
take in five seconds, which is what a page follows, and what a killed Fournil leaves to resume from. Once
the engine ends, or Fournil stops, the whole session replaces what was recorded, before the final
manifest. Each of these last writes is tried again while the database fails, for a minute and a half at most.
Nothing else of the engine's directory is stored, neither its settings nor its output: it goes with
the run's directory.

The state directory holds only what a process makes again: the mirrors, the publisher's clones and
the directories of the runs going, which the next `fournil standalone` removes when a killed one
left some. It can be lost between two runs, and a resumed session continues from another machine.

## Implementing a ticket

```mermaid
sequenceDiagram
  participant F as forge
  participant S as scheduler
  participant R as runner + engine
  participant A as artifact store
  participant P as publisher

  S->>F: label running
  S->>R: start author run at base commit
  R->>R: prepare the tools, then the engine
  R->>A: bundle, manifest, transcript
  R-->>S: done
  S->>P: publish
  P->>A: fetch bundle
  P->>F: push branch fournil/N, open pull request
  F-->>S: CI green
  S->>P: review
  P->>F: fetch the branch
  P-->>S: diff
  S->>R: start reviewer run on the base branch, diff as input
  R-->>S: approve
  S->>P: post the verdict, enable auto-merge
  P->>F: review comment, enable native auto-merge
  F-->>S: merged, issue closed
```

## Preparing the workspace

The workspace is prepared before the engine starts: the ticket's repository at the base commit, the
mirrors updated, then, for the author, the repository's tools prepared: `fournil-prepare`, the
[tools image](/security/sandbox/#the-tools-image)'s own program, runs once in the workspace, with the
privileges of the agent's commands and none of the engine's variables. In Fournil's image it runs
`mise install` when the repository has a configuration of mise's, and bash evaluates `mise env` before
each command, the `[env]` of the repository's `mise.toml` included, so a tool the agent adds there is on
the `PATH` of its next command. The local runner does the same with the `mise` of the host, if there is
one. pi itself gets nothing of it: a `NODE_OPTIONS` the branch sets there would load a file of the branch
into pi, next to the run's tokens.

A preparation that fails ends the run with `tools_unavailable`, before the engine starts and so at no
cost, with the end of what it printed. It counts as an attempt, as a crash does, and the author of the
next one is told why. The spec check and the reviewer run no command, so they need no tool and nothing is
prepared for them: the branch they read is an agent's, and code of its own in the reviewer's pi could
write its verdict.
 The skills and the `AGENTS.md` the author loads are the
ones committed in the ticket's repository, read from its working branch. Nothing in a mirror is
loaded or installed.

## Every loop resumes the author

Every loop goes back to the author's session, forked into the new run: a red CI with the failing logs, a
`request_changes` with the reviewer's comments, a rebase conflict with the conflicting files, a
maintainer's change request on the pull request. Each one counts as an attempt, and every attempt
spends from the same ticket budget. A clean rebase is mechanical: it reruns CI and consumes no
attempt, and the reviewer then reviews the rebased change again.

The changes a review or a maintainer requested stay due until an author's run answers them: until one
that started after the request ends with `done` or `nothing_to_do`. A run that crashes, that is interrupted
or cancelled, or that its budget or its time stops may never have read them, so when an author's run stops this way or
ends with `failed`, the next one is given them again, with why the last one stopped if it goes on in
its session. An author stopped halfway thus reads again what it already did, which costs less than
another review asking for the same changes. Two runs are not given them:

- the first of the author after the ticket's repository
  [moved to another workspace](/workflow/workspaces/#the-workspace-a-ticket-runs-for), which starts
  from the issue alone;
- one that starts over with the replies to an author's questions, when the session that asked cannot
  go on.

To the scheduler, an approval holds for one commit, the head the review read, which its manifest
records. An approval of another head than the pull request's sends the ticket back to `ci`, from
`review` as from `merging`, whether a rebase or a person's push moved the head. The check compares
commits instead of trusting that each rebase was recorded: the rebase is pushed before the ticket
moves, and Fournil can stop between the two.

The forge must not merge what the scheduler sends back. Auto-merge is therefore enabled on the
approved commit alone, and turned off as soon as the scheduler sees it on for another head in
`review`, or at all in `ci`, and on any other head in `merging`. It is also turned off before every push and before the label moves, never after:
stopping in between leaves an approved change waiting, not an unreviewed one free to merge.
