---
title: Components
description: "The puller, the scheduler, the publisher, the reviewer, the notifier and the database."
sidebar:
  order: 2
---

`fournil standalone` serves the [web UI](/architecture/web-ui/) and runs three loops: in one the puller
reads the forges, in the second the scheduler decides, and in the third the publisher does on the forges
what the scheduler decided. The
puller hands what it read to the scheduler through the database, and the scheduler asks the publisher
through a queue there, so each of the three also runs [in a process of its
own](/architecture/what-runs-where/#the-roles-apart); the others talk only through events and ports. The runner and the engine, which
start the agents, have a page of their own: [Runs](/architecture/runs/); so do the
[forge adapters](/architecture/forges/), the [broker](/architecture/broker/) and the
[web UI](/architecture/web-ui/).

```mermaid
flowchart TB
  forge["forges"] -->|"poll, conditional requests"| puller["puller"]
  puller -->|"snapshot"| db[("PostgreSQL")]
  db -->|"snapshot"| scheduler["scheduler"]
  scheduler -->|"start, resume, cancel"| runs[("runs asked for")]
  runs -->|"claim, stand"| runner["runner"]
  scheduler -->|"command"| queue[("publisher's queue")]
  queue -->|"report"| scheduler
  queue <-->|"command, report"| publisher
  runner -->|"process, container or pod"| engine["engine: pi"]
  engine -->|"MCP over HTTP, run token"| broker["broker"]
  engine -->|"commits, transcript"| runner
  runner -->|"bundle, manifest, transcript"| artifacts[("artifact store")]
  artifacts -->|"bundle"| publisher
  publisher["publisher"] -->|"push, PR, verdict, merge"| forge
  scheduler -->|"append"| events[("event log")]
  events -->|"events a person must act on"| notifier["notifier"]
  notifier -->|"outbound webhooks"| chat["Slack / Discord / Teams"]
```

A pass of the puller, then the tick it wakes, run in this order:

```mermaid
sequenceDiagram
  participant F as forges
  participant Pu as puller
  participant D as PostgreSQL
  participant S as scheduler
  participant R as runner
  participant P as publisher
  participant L as event log
  participant N as notifier

  Pu->>F: conditional reads: issues, pull requests, CI
  F-->>Pu: changes, or 304 Not Modified
  Pu->>D: snapshot, dated when the pass started
  D-->>S: notification
  S->>D: read a snapshot started after its last tick
  S->>D: read how the runs asked for stand
  S->>F: set each ticket's next label
  S->>D: ask for a run, or for the end of one
  S->>D: file a command: publish, post a verdict, merge
  S->>L: append what it did
  D-->>R: notification
  R->>R: start the run, or stop it
  R->>D: started, ended
  D-->>P: notification
  P->>F: push, comment, turn auto-merge on or off
  P->>D: report
  D-->>Pu: notification, for an early pass
  N->>L: read what was appended
  N->>N: post to Slack, Discord or Teams
```

## Puller

Lists, in the repositories the workspaces manage, the open issues carrying a `fournil::*` label, their dependencies, comments and pull requests,
and turns them into observations. It uses conditional requests, so an unchanged forge costs next to
nothing in API quota: on GitHub, one GraphQL point a pass for each fifty tickets under way in a
repository, to [tell who edited them](/architecture/forges/), and one for each dependency that is not
a tracked ticket. It never decides anything. A repository it cannot read is reported
unreachable, and an issue it cannot read unreadable: the scheduler leaves their tickets as they are
rather than taking them for untracked. It reads
the forge connections side by side, and gives each thirty seconds a pass for its repositories, then
thirty for their tickets: one whose forge hangs holds back the others no longer than that. Once a
connection has spent the time of one of the two, or its forge failed three calls in a row, the rest
of them waits for the next pass, which starts with it. What one pass could not read in all its time
goes last in the next twenty. A connection that is rate limited is left altogether until the next
pass.

Each pass ends in the database, as the snapshot the scheduler works from: a row of
`repository_snapshots` per repository, with its tracked issues, their bodies, the answers to the
tickets that wait for one and their pull requests. Of a comment whose author's answers do not count,
only Fournil's hidden marker is kept. A pass replaces what an earlier one kept of the
repositories it read, and the next one drops what was kept of a repository no workspace manages any more. Only the scheduler's role and the puller's read that table. A
ticket whose body and answers exceed 4 MiB is unreadable, the changes requested on a pull request
are cut short past 1 MiB, and a repository whose row exceeds 200 MiB is unreachable: none holds back
another repository.

Once the snapshot is there, the puller keeps in the database, for the [web UI](/architecture/web-ui/#what-the-forges-said),
what the forges said of each ticket of a repository a workspace manages: the title, the state, who
set it `ready`, its dependencies and its profile, and its pull request's number, state and CI,
never the issue's body nor its comments. It also asks the forges what the scheduler has no use
for: where an issue that is no longer tracked stands, and the pull request of a ticket that left
the states which have one, until both are closed. These questions stop after 10 seconds, and the
next pass starts with those left. A ticket its forge no longer has is removed, and so are, at each pass, those of a
repository no workspace manages. When the database refuses the records, the UI shows the previous
pass.

### Sharing the workspaces

Several pullers may run, each `fournil puller`, `fournil controller` or `fournil standalone` having one.
They share the workspaces, so that each is read by one puller:

- **A puller shows it is alive** in a row of `pullers`, every five seconds. Silent for 30, it is taken for
  dead by the next puller that looks, which frees its workspaces. One that stops frees them at once.
- **Before each pass, it takes its part**: the workspaces that manage a repository, divided evenly
  between the pullers alive. It gives up what exceeds its part, takes what nobody holds, and keeps the rest, so that
  a puller that joins or leaves moves as few workspaces as possible. A workspace given up is read
  again at the next pass of the puller that takes it.
- **A pass counts only while its puller holds the workspace.** It is kept in a transaction that checks so:
  what a puller taken for dead read in the meantime is dropped.

Each puller opens the forge credentials of its workspaces with the private key of
[`[model_providers]`](/reference/configuration/#model_providers), so all of them have the same key and
the same [`allowed_hosts`](/reference/configuration/#allowed_hosts): a workspace whose puller lacks one or the other is
unreachable, and no other puller takes it.

## Scheduler

Owns the [ticket lifecycle](/workflow/ticket-lifecycle/). From the puller's snapshot it computes the next
transition of each ticket and performs it, within the concurrency limit of each repository and the
[quotas](/operate/accounts/#quotas) of each workspace's creator. Exactly
one scheduler is active at a time: the one that holds the [instance
lock](#the-instance-lock); the others wait for it. It keeps no ticket's state of its own: each tick, that state is the ticket's label,
its runs are the manifests in the artifact store since the ticket was last set `ready`, and the runs
alive are those [asked of the runner](#the-runs-asked-for) and not ended. It asks for the author's runs
and the [reviewer's](#reviewer) there, asks the
publisher [through a queue](#the-publishers-queue), and records what it does in the event log, which the notifier reads from. A run's end and cost go there
too: the scheduler reports them from the run's manifest once the run ended, whether it still works on
the ticket or not.

Before it asks for a run, a tick reads from the forge the heads of the repositories of its workspace,
once for all the workspace's runs, in thirty seconds at most. Past a minute of these reads in all, it
begins no other: the workspaces left wait for the next tick, where the one that has waited the longest goes
first.

A tick starts as soon as a snapshot is kept, and after `timing.poll_interval` without one: it then
moves no ticket, but still counts what the runs that ended spent, and stops those of a spent day. The
scheduler acts once on what a pass read of a repository, and only when the puller started reading at least two seconds
after the scheduler's last tick on that repository ended. An earlier one may show a ticket as it was before
that tick moved it, and the scheduler would take the same step again. For the same reason, a
scheduler that starts, or that lost the [instance lock](#the-instance-lock) and holds it again, waits
for a pass that starts after that. Both dates come from the database's clock, the one both read.

`fournil scheduler` and `fournil controller` have no runner beside them, and ask [those apart](#the-runners).
Without [`runner.public_key_file`](/reference/configuration/#runner), they take every step but those that
start a run: such a ticket waits in the state it is in, as it does when the day of its budget is spent.

### The runs asked for

The scheduler never calls the runner. It files each run it wants as a row of `runs`, and the runner's
own loop claims it, with `SELECT … FOR UPDATE SKIP LOCKED`: the workspaces take turns, each with its
oldest run first. Four start at once, two of one workspace at most. A start that takes ten minutes is stopped, and its place given to another.
The runner then records there that the run started, that it ended, or why it never started.

- **What a run starts from is sealed.** The row carries the run's whole specification, its git tokens
  and its gateway and broker tokens included, sealed to the runner's public key for that run, its workspace and
  its ticket. The claim erases it, and so does whatever ends the run before that. `fournil standalone`
  draws the key pair at start-up and keeps it in memory; [runners apart](#the-runners) share one the
  operator writes.
- **A ticket has one run at a time**, which a unique index enforces. A run that is asked for counts as
  going before it starts, and its ticket waits until it does.
- **A cancel is a mark on the row.** A run no runner claimed ends at once. The runner stops the others
  as soon as it is notified, or within five seconds, and the scheduler sees the end at a later tick.
- **A run past its time is cancelled the same way.** Before each tick, the scheduler marks the runs
  whose engine started longer ago than the [quota](/operate/accounts/#quotas) of the workspace's creator
  allows, on the database's clock, and records why: the run's manifest then says `timed_out`. A run
  that finished before it was stopped keeps its outcome.
- **A run counts in its creator's quota from its row**, which holds whose quota it is: the count
  survives a restart, and the deletion of the workspace.
- **A run that did not start is asked for again**, and the logs say why it did not. An author the
  reviewer sent back is asked again for the same changes, with those a maintainer requested since, and its
  ticket stays in `running`: the commit is not reviewed twice. One that was to go
  on from a person's replies first puts its ticket back in `waiting-user`, without asking the
  questions again, so that every reply counts, those posted since included. One whose engine alone did
  not start has a manifest: it is a crashed attempt, and the next one is not given the replies,
  nor the logs of a red CI or the files of a conflict.
  The changes requested of an author are [given again](/architecture/runs/#every-loop-resumes-the-author).
- **The scheduler logs `run.started` once the engine runs, and deletes the row once it reported the
  run's end.** What a run used is counted before that.
- **A run is its runner's for as long as the runner shows it.** The row holds the id of the runner that
  claimed it, and when that one last renewed it, on the database's clock: every five seconds.
  Before each tick, the scheduler that holds the [instance lock](#the-instance-lock) ends the runs not
  renewed for 30 seconds: their runner died, or the answer to its claim was lost. Such a run is
  `interrupted`, and its session is resumed by the next one.
- **A runner cut off stops its runs before that.** One the database has not answered for 15 seconds
  interrupts them itself, before the scheduler has them resumed. It also
  interrupts a run it finds ended without it.
- **A run asked of runners that are gone ends**: the public key of a row tells whom it was sealed to,
  and before each tick the scheduler ends those no runner claimed whose key is not the one it seals to.
- **A run no runner claims waits.** After five minutes, the scheduler warns of it at each tick: no
  runner is up, those that are have another private key, or the starts under way take all their places.

## The runners

`fournil runner` is a [runner](/architecture/runs/#runner) in a process of its own, one or several. It
talks to the scheduler through the database alone, and shares no volume with it nor with the other
runners: a session is resumed from the artifact store, on whichever runner claims the run.

What it holds is what it takes to start a run: the engine's socket or the right to create pods, exec in
them and create their Secrets in the runs' namespace, and the private key that opens the runs asked for,
each with its gateway and broker tokens and URLs, and its git token, which
[reaches more than the run](/security/limitations/). It is given no key of a model provider, of a forge
connection nor of the model gateway, and its [database role](#database-roles) reads none of their
credentials, sealed or not.

- **It removes what a dead runner left.** At start and every minute, each runner lists the pods and Secrets, or the
  containers, of the instance, then asks the database which of their runs a runner still follows,
  and removes the others.
- **It erases its mirrors by itself**, every minute, of the repositories their workspace no longer
  attaches, or of the workspaces deleted.
- **A concurrency limit or a quota is the scheduler's**, which counts the rows of `runs`: more
  runners start no more runs.

## Publisher

The only component that writes code to the forge: it fetches the bundle into its own clone, checks
it against the run's manifest, rebases it on the default branch, pushes the branch
`fournil/<issue>`, opens or updates the pull request, posts the reviewer's verdict, rebases a branch
that fell behind its default branch, and enables native auto-merge once the scheduler finds every
gate passing. It turns auto-merge off before each push to an open pull request, and when the
scheduler asks. It lists the files each pull request changes for the scheduler's gates.
It replaces the head it started from and no other: a push that
came meanwhile fails its own, which the scheduler asks for again. These steps can be done again: a rebase replays the commits with their author dates as
committer dates, so publishing the same run onto the same base pushes the same commits, and a
verdict comment carries the id of its review run in a hidden marker, so posting that run's verdict
again posts nothing.

It runs inside `fournil standalone` and `fournil controller`, and alone as [`fournil
publisher`](/reference/command-line/#fournil-publisher), one or several, on machines of their own: a
publisher needs the database, the operator's configuration with the private key that opens the
workspaces' forge credentials, and a state directory no other publisher uses, which it locks. Before
each command, it reads from the database which connection the repository is attached through, and
keeps to it until the command ends; it refuses a command whose workspace no longer manages the
repository. Each workspace has a clone of its own of a repository, and every minute the publisher
erases those of the repositories their workspace no longer manages.

### The publisher's queue

The scheduler never waits for the publisher. A step that needs it files a command in
`publisher_commands`, and stops there; the tick that finds the command done takes the step again from
its start, reads the report and goes on. The commands are `publish`, `update`, `changes`, `review`,
`post_verdict`, `enable_auto_merge`, `disable_auto_merge` and `rerun_ci`. `review` starts nothing: it
gives the diff the [reviewer](#reviewer) reads, and the scheduler starts the run, so that no publisher
has the means to.

- **A report belongs to the workspace that asked.** When another workspace takes over a repository, the
  scheduler withdraws what the former one asked, and reads none of its reports.
- **One command at a time per ticket.** A publisher claims the oldest unfinished command of a ticket
  with `SELECT … FOR UPDATE SKIP LOCKED`, and works on up to four tickets at once, two of a
  repository at most for what uses its clone, so that a remote that hangs leaves room for the others
  and for turning auto-merge off. A ticket's commands are
  done in the order they were filed.
- **A command belongs to a publisher as long as its transaction lasts.** The publisher shows it every
  five seconds that it is still there. When its connection ends, or after 30 seconds of silence, the
  command is another publisher's to do again, which leaves the forge as doing it once, but for a CI run
  again. A publisher that finds its connection lost drops the work. One that is stopped ends its
  commands first. A git transfer that stalls fails after a minute, a TLS handshake after five, and
  any command after ten.
- **A command is filed once.** Its key names the run or the head of the pull request it is about, so
  a report about one head never answers a question about another.
- **No report outlives its question.** When a step ends, the scheduler deletes all its ticket's
  commands but those a waiting step asked for, and those of a ticket it no longer works on, or of
  a repository the configuration no longer names. A failed
  command is deleted too, and filed again at the next tick. A command under way is left to end.
- **The label waits for auto-merge to be off.** A step that sends an approved change back moves the
  label once the publisher reported auto-merge off, and `enable_auto_merge` is not filed while the
  ticket has a `disable_auto_merge` in the queue.

A command that succeeds has the puller read the forges without waiting for the end of
`timing.poll_interval`, ten seconds after its last pass at the soonest. What a waiting ticket asks at
every pass does not: the checks of a ticket in `merging`, or turning auto-merge off again while a
change request waits for the next day's budget.

### Tickets opened through the API

The web UI holds no key to the forge credentials, so
[`POST …/tickets`](/use/api/#open-a-ticket) goes through the publisher:

```mermaid
sequenceDiagram
  participant Client as script or fournil mcp
  participant UI as web UI
  participant DB as PostgreSQL
  participant Publisher
  participant Forge
  Client->>UI: POST …/tickets
  UI->>UI: role, token, repository, projects, text
  UI->>DB: files the request in ticket_requests
  DB-->>Publisher: wakes it
  Publisher->>DB: marks it started
  Publisher->>Forge: reads the dependencies
  Publisher->>Forge: opens the issue
  Publisher->>DB: writes how it ended
  UI->>DB: reads the answer, deletes the request
  UI-->>Client: 201 and the issue's URL
```

- **Each checks what it alone knows.** The web UI checks what the workspace holds: the caller's role,
  the repository, the projects its dependencies share with it. The publisher checks that the request's
  workspace is the one that manages every repository named, then what the forge says of the
  dependencies, and checks the text again.
- **A request is started once.** Opening an issue twice leaves two, so a publisher marks a request
  started before it calls the forge, and no other takes it after a crash: the caller is told that the
  issue may be there. This is why requests are not commands of the
  [queue](#the-publishers-queue), which are done again.
- **An answer comes within a minute.** A request no publisher started within 12 seconds is withdrawn, and
  answers that nothing was opened. One started has 45 seconds. A caller that hangs up withdraws nothing:
  the issue may be opened all the same.
- **No workspace takes every place.** A publisher works on four requests at once, and starts none of a
  workspace that has one under way; two publishers that claim at the same instant may each start one.
- **Requests do not stay.** The web UI deletes each one with its answer, and a publisher those an hour
  old, left by a web UI that stopped.

## Reviewer

A run of the reviewer role, which the scheduler asks the runner for once CI is green, in a fresh
session sharing nothing with the author's, with read-only tools, in a workspace at the head of the
base branch, with the diff the publisher read as input. The scheduler reads its verdict in the run's
manifest, and the publisher posts it.

## Notifier

Subscribes to the events a person must act on (an agent's questions, a ticket handed to a human, a
ticket blocked for too long, a spent budget, a forge connection about to expire or replaced by another) and posts them to the
[webhooks](/use/workspaces/#webhooks) of the workspace concerned: a text message to
Slack and Discord, an Adaptive Card to a Teams Workflows webhook, each with a link to the issue. It
only sends: answers come back through the issue. An event about a ticket goes to the workspace that
managed its repository when it happened, as in the UI's history, and to nobody when none did.

A webhook URL is a credential, sealed in the database as a forge connection's is, never logged. Before
each post, the notifier checks again that it is `https` to the chat's own hosts or to one of
[`webhook_hosts`](/reference/configuration/#webhook_hosts), and it follows no redirect. Questions and reasons come from
agents, so they are escaped for each platform, and Discord messages allow no mention. An event of a
type it does not know is skipped.

It reads the [event log](/architecture/state-and-events/#appending-and-reading) in a task of its
own, beside the scheduler, so neither a slow webhook nor a failing one holds back or fails an append. Each
workspace has a queue of its own, 50 messages long, so its slow webhooks hold back its own messages alone:
one message goes to all its webhooks at once, each given 10 seconds, before the next. Its cursor is in the
database: a restarted Fournil goes on after the last event the notifier took, what was appended
while it was stopped included, and the first start begins at the end of the log.

The notifier is best-effort. Every webhook gets the message even when another fails, and a failed
post is not retried: its reason shows beside the webhook, to the workspace's owners and admins, until
a message goes through. Chat webhooks take no idempotency key, so the notifier moves its cursor past an
event before it posts it: an event is never posted twice, and a crash loses the posts still queued, as a
stop does after 10 seconds. The
event stays in the log and the state on the issue.

## Database

[store-postgres](https://github.com/therealm-tech/fournil/tree/main/store-postgres) connects to the PostgreSQL database the
operator's `[database]` section names, each password read from a file, never from the URL. The
`Accounts` store holds the UI's accounts and every credential proving one, each query a SQL file
under [store-postgres/queries/accounts](https://github.com/therealm-tech/fournil/tree/main/store-postgres/queries/accounts).

The migrations are SQL files under [store-postgres/migrations](https://github.com/therealm-tech/fournil/tree/main/store-postgres/migrations), embedded in
the binary. `fournil migrate` alone applies them, as the owner of `database.url`; sqlx holds a
lock of its own while it migrates, so two `fournil migrate` started together migrate once. Every
other command connects as its component's role and first checks the schema: every migration of
its build applied, none failed, none changed and none it does not know. Otherwise it refuses to
start and says why: a database behind asks for `fournil migrate`, one ahead for the newer release
that migrated it.

### Database roles

```mermaid
flowchart TB
  migrate["fournil migrate"] -->|"owner: migrations, roles, GRANT"| db[("PostgreSQL")]
  standalone["fournil standalone"] -->|"scheduler's role, UI's role"| db
  ui["fournil ui, messages, events"] -->|"UI's role"| db
  controller["fournil controller, scheduler"] -->|"scheduler's role"| db
  runner["fournil runner"] -->|"runner's role"| db
  publisher["fournil publisher"] -->|"publisher's role"| db
  puller["fournil puller"] -->|"puller's role"| db
  broker["fournil broker"] -->|"broker's role"| db
```

Each component connects as a role of its own, `database.roles.<component>` in the
[configuration](/reference/configuration/#database). `fournil migrate` refuses a server older than
PostgreSQL 16, where `CREATEROLE` reaches every role but the superusers, and a database where
every role may create schemas, or objects in the schema `public`, as a cluster upgraded from
PostgreSQL 14 or older allows. After the migrations, in
one transaction, it:

- creates each role that is missing, able to log in and nothing more, its comment naming the
  database it serves; this takes `CREATEROLE`;
- sets the password of each role whose `password_file` the configuration names, as a
  SCRAM-SHA-256 verifier it computes itself, and logs none of these statements; it refuses to
  for a role it did not create for this database, which may serve another application;
- refuses a role that can do more than its grants: a superuser, a role with `CREATEROLE`,
  `CREATEDB`, `REPLICATION` or `BYPASSRLS`, a member of another role, a role with a member other
  than the owner who created it, the owner of a database or of an object of one, a role that may
  create schemas in the database or objects in the schema `public`; and a role whose comment
  names another database;
- takes back every privilege each role holds on the schema's tables and sequences, then grants it
  those its component needs, and nothing else.

`fournil standalone` connects as the scheduler, whose role its puller, its publisher, its purger and
its runner share, as the UI and, when its runs are processes or containers of its host, as the model
gateway; `fournil controller` connects as the scheduler alone, `fournil scheduler` too, `fournil ui` as
the UI, `fournil gateway` as the gateway, `fournil broker` as the broker, `fournil puller` as the puller, `fournil
runner` as the runner, and `fournil publisher` as the publisher. The UI writes the accounts, what its replicas count and the sessions logged out of, the workspaces, their providers, forge
connections and profiles, and requests the purges of a deleted workspace; the scheduler reads the
workspaces, their models and budgets, seals a credential again to the current public key, records
what a forge says of a connection's credential, why a webhook failed, the repositories it reaches and the alerts it sent
for stuck tickets, marks a purge done, files and deletes the publisher's commands and the runs asked
for, whose progress the runner beside it records as the same role, keeps what the puller, which runs beside
it, read of each ticket, for the UI to show,
opens and closes the runs' leases, whose counts the gateway keeps, and opens and deletes the runs'
[accesses to the broker](/architecture/broker/#grants-and-tokens). As the scheduler's role
too, the runner writes the [artifact store](/architecture/runs/#artifact-store) and the purger erases runs from it; the UI's role reads the manifests and the
transcripts, never the bundles. In `fournil standalone`, the
puller, the publisher and the broker append to the event log as the scheduler's role, and the broker
and the notifier read it as that role; the UI's role only reads it, and `fournil messages` and
`fournil events` connect as the UI's. The publisher's role does the commands of the queue and can file
none, answers the tickets the UI's role asks for, reads the manifests, the bundles, the repositories the workspaces attached and the sealed forge
credentials, and appends to the event log. The puller's role shares the workspaces, keeps what the
forges said, reads the same attached repositories and sealed forge credentials, and appends to the event log.
Neither reads a model credential. The runner's role claims the runs and files none, closes their leases
without reading the credential one holds, writes the artifact store, and reads which repositories are
attached. The gateway's role reads the leases, writes their counts, and sees of the runs, through the
`gateway_runs` view, only which a runner follows. The broker's role reaches no table but the schema's version: its
`broker_` views show it the runs in flight, the messages of their projects and what their tickets read,
and append what these runs post and read:

| Table | `ui` | `scheduler` | `gateway` | `publisher` | `puller` | `runner` | `broker` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `_sqlx_migrations` | SELECT (version, success, checksum) | SELECT (version, success, checksum) | SELECT (version, success, checksum) | SELECT (version, success, checksum) | SELECT (version, success, checksum) | SELECT (version, success, checksum) | SELECT (version, success, checksum) |
| `users` | SELECT, INSERT, UPDATE | | | | | | |
| `identities` | SELECT, INSERT, UPDATE, DELETE | | | | | | |
| `api_tokens` | SELECT, INSERT, UPDATE, DELETE | | | | | | |
| `invitations` | SELECT, INSERT, UPDATE, DELETE | | | | | | |
| `password_resets` | SELECT, INSERT, UPDATE, DELETE | | | | | | |
| `revoked_sessions` | SELECT, INSERT, DELETE | | | | | | |
| `counted_attempts` | SELECT, INSERT, DELETE, UPDATE (expires_at) | | | | | | |
| `quota_exceptions` | SELECT, INSERT, UPDATE, DELETE | SELECT | | | | | |
| `workspaces` | SELECT, INSERT, UPDATE, DELETE | SELECT | | | | | |
| `workspace_slugs` | SELECT, INSERT, UPDATE | | | | | | |
| `workspace_members` | SELECT, INSERT, UPDATE, DELETE | | | | | | |
| `member_invitations` | SELECT, INSERT, UPDATE, DELETE | | | | | | |
| `workspace_repositories` | SELECT, INSERT, UPDATE | SELECT, UPDATE (connection_id) | | SELECT | SELECT | SELECT (workspace_id, forge, repository_path, detached_at) | |
| `projects` | SELECT, INSERT, DELETE, UPDATE (display_name, is_default) | SELECT | | | | | |
| `project_repositories` | SELECT, INSERT, DELETE | SELECT | | | | | |
| `connection_repositories` | SELECT | SELECT, INSERT, DELETE | | | | | |
| `model_providers` | SELECT, INSERT, UPDATE, DELETE | SELECT, UPDATE (recipient, encapsulated_key, ciphertext, nonce) | | | | | |
| `provider_models` | SELECT, INSERT, DELETE | SELECT | | | | | |
| `budgets` | SELECT, INSERT, UPDATE, DELETE | SELECT | | | | | |
| `profiles` | SELECT, INSERT, UPDATE, DELETE | SELECT | | | | | |
| `profile_models` | SELECT, INSERT, DELETE | SELECT | | | | | |
| `forge_connections` | SELECT, INSERT, DELETE, UPDATE (display_name, updated_at, recipient, encapsulated_key, ciphertext, account_name, scopes, expires_at, checked_at, unusable_reason, warned_days, listed_at, list_due_at) | SELECT, UPDATE (recipient, encapsulated_key, ciphertext, account_name, scopes, expires_at, checked_at, unusable_reason, warned_days, listed_at, list_due_at) | | SELECT (id, workspace_id, connection_kind, web_url, app_id, recipient, encapsulated_key, ciphertext, unusable_reason) | SELECT (id, workspace_id, connection_kind, web_url, app_id, recipient, encapsulated_key, ciphertext, unusable_reason) | | |
| `webhooks` | SELECT, INSERT, DELETE, UPDATE (display_name, updated_at, recipient, encapsulated_key, ciphertext, failure) | SELECT, UPDATE (recipient, encapsulated_key, ciphertext, failure) | | | | | |
| `repository_purges` | INSERT | SELECT, UPDATE (done_at) | | | | | |
| `stuck_alerts` | | SELECT, INSERT, UPDATE (blocked_since) | | | | | |
| `ticket_observations` | SELECT | SELECT, INSERT, UPDATE, DELETE | | | SELECT, INSERT, UPDATE, DELETE | | |
| `observation_passes` | SELECT | SELECT, INSERT, UPDATE | | | SELECT, INSERT, UPDATE | | |
| `repository_snapshots` | | SELECT, INSERT, UPDATE, DELETE | | | SELECT, INSERT, UPDATE, DELETE | | |
| `pullers` | | SELECT, INSERT, DELETE, UPDATE (seen_at) | | | SELECT, INSERT, DELETE, UPDATE (seen_at) | | |
| `puller_workspaces` | | SELECT, INSERT, DELETE | | | SELECT, INSERT, DELETE | | |
| `publisher_commands` | | SELECT, INSERT, DELETE, UPDATE (finished_at, report, failure) | | SELECT, UPDATE (finished_at, report, failure) | | | |
| `ticket_requests` | SELECT, DELETE, INSERT (id, workspace_id, draft) | SELECT, DELETE, UPDATE (started_at, opening) | | SELECT, DELETE, UPDATE (started_at, opening) | | | |
| `runs` | SELECT (workspace_id, forge, repository_path, ended_at) | SELECT, INSERT, DELETE, UPDATE (encapsulated_key, ciphertext, runner_id, claimed_at, renewed_at, started_at, announced_at, cancel_asked_at, connection_lost, timed_out, ended_at, failure) | | | | SELECT (run_id, workspace_id, forge, repository_path, issue, recipient, encapsulated_key, ciphertext, filed_at, runner_id, claimed_at, cancel_asked_at, ended_at), UPDATE (encapsulated_key, ciphertext, runner_id, claimed_at, renewed_at, started_at, ended_at, failure) | |
| `event_log` | SELECT | SELECT, INSERT (cloudevent) | | SELECT (id), INSERT (cloudevent) | SELECT (id), INSERT (cloudevent) | | |
| `event_cursors` | | SELECT, INSERT, UPDATE (seq) | | | | | |
| `run_manifests` | SELECT | SELECT, INSERT, DELETE, UPDATE (manifest) | | SELECT | | SELECT, INSERT, UPDATE (manifest) | |
| `run_bundles` | | SELECT, INSERT, DELETE | | SELECT | | SELECT, INSERT, DELETE | |
| `run_state` | SELECT | SELECT, INSERT, DELETE | | | | SELECT, INSERT, DELETE | |
| `gateway_leases` | | SELECT, INSERT, UPDATE, DELETE | SELECT, UPDATE (used_tokens, used_usd, reserved_tokens, reserved_usd, calls) | | | SELECT (run_id, budget_usd, budget_id, budget_day, used_tokens, used_usd, reserved_tokens, reserved_usd, calls, closed_at), UPDATE (used_tokens, used_usd, reserved_tokens, reserved_usd, calls, closed_at), DELETE | |
| `gateway_calls` | | SELECT, DELETE | SELECT, INSERT, UPDATE, DELETE | | | SELECT, DELETE | |
| `gateway_days` | | SELECT, INSERT, UPDATE, DELETE | SELECT, UPDATE (spent_usd, reserved_usd) | | | SELECT, UPDATE (spent_usd, reserved_usd) | |
| `gateway_runs` | | | SELECT | | | | |
| `broker_access` | | SELECT, INSERT, DELETE, UPDATE (handed_ids) | | | | | |
| `live_messages` | | SELECT | | | | | |
| `broker_grants` | | SELECT | | | | | SELECT |
| `broker_messages` | | SELECT | | | | | SELECT |
| `broker_readings` | | SELECT | | | | | SELECT |
| `broker_events` | | INSERT (cloudevent) | | | | | INSERT (cloudevent) |

[store-postgres/src/roles.rs](https://github.com/therealm-tech/fournil/blob/main/store-postgres/src/roles.rs)
holds these grants, and a test fails when this table and the code differ, or when a table of the
schema is granted to no component. The tests of the UI, of the scheduler, of the runner and of the publisher's queue reach the
database as their component's role, so a query outside its grants fails there as it would in production.

## The instance lock

```mermaid
stateDiagram-v2
  state "held" as held
  state "lost" as lost
  state "waiting" as waiting
  [*] --> held : advisory lock taken once the schema is checked
  [*] --> waiting : another instance holds it
  waiting --> held : that instance stops, or loses it
  held --> lost : a check fails or takes over five seconds
  lost --> held : a new connection takes the lock again
  note right of lost
    no tick starts and no run is asked for;
    runs already going go on
  end note
```

The instance lock is a PostgreSQL advisory lock, taken by `fournil standalone`, `fournil controller` or
`fournil scheduler` once it has checked the schema, on a connection of its own outside the pool. The lock belongs to that connection's
session, so it lasts exactly as long as the connection: an instance that crashes or loses the
network loses it once the server ends its session, and the next instance needs no cleanup. An
instance that finds the lock taken asks for it again every second, and takes over once the other
stops. Meanwhile, `fournil controller` pulls and publishes, and `fournil standalone` serves the web UI
alone. Its runner starts by removing the runs the last one left in the state directory: on one shared
by two `fournil standalone` of a machine, the second asks for the instance lock only once the first's process has
ended, which may lose that lock with its runs still going. An instance that takes over leaves out
the passes started within two seconds, for what the other may just have written to a forge. The
server ends the session of an instance whose machine or network is lost after some 20 seconds.
A task checks
the connection every second; a check that fails, or takes longer than five seconds, marks the lock
lost. From then on the scheduler starts no tick; the one under way
finishes, and the runs it asks for, its commands and what it writes to a forge are refused. The puller and the publisher go on, which any number of
instances may have. Runs already going or asked for go on, until another
instance takes the lock and [ends them](#the-runs-asked-for). The task opens a new connection
every second until one takes the lock again, which another instance may hold in the meantime, and
the ticks resume once it does.
