---
title: Workspaces
description: "Who reads what: workspaces, roles, the repositories they hold, and what deleting one erases."
sidebar:
  order: 2
---

```mermaid
erDiagram
  ACCOUNT ||--o{ MEMBERSHIP : "holds"
  WORKSPACE ||--o{ MEMBERSHIP : "has, each with a role"
  WORKSPACE ||--o{ FORGE_CONNECTION : "brings"
  FORGE_CONNECTION |o--o{ STAY : "reaches the repository of"
  WORKSPACE ||--o{ STAY : "held a repository during"
  REPOSITORY ||--o{ STAY : "was held during"
  WORKSPACE ||--|{ PROJECT : "groups its repositories in"
  PROJECT }|--o{ STAY : "gathers"
  WORKSPACE ||--o{ MODEL_PROVIDER : "calls models through"
  WORKSPACE ||--|{ PROFILE : "defaults and named profiles"
  ACCOUNT ||--o{ API_TOKEN : "owns, one workspace each"
  WORKSPACE ||--o{ API_TOKEN : "is read by"
```

## Roles

A workspace is where a team reads what Fournil does: a name, a slug unique on the instance,
its members each with a role, and the repositories it holds. What each role reads and manages
is in the [roles table](/use/workspaces/#roles). The last owner can
neither leave nor be demoted, checked under a lock on the workspace's row, so that two owners
demoting each other at once cannot both succeed. A role change, a removal and a new member
invitation read the role of the account asking, and of the member it touches, under that same
lock: an admin's change racing an owner's promotion finds the promoted owner and is refused. An instance admin manages accounts, not what a workspace attaches or shows: it reads none it is
not a member of.

## Slugs and reads

Every read of what Fournil observed sits under `/api/v1/workspaces/{slug}`, and the `Seat`
extractor reads the caller's role there on every request. A workspace the caller is not a
member of answers 404, like one that does not exist, so that a slug tells a stranger nothing. A
renamed workspace keeps its earlier slugs, which no other workspace can take: one answers 308 to
the same address under the current slug, after the membership check, and an old link never
leads to another workspace. A deleted workspace's slugs stay taken, by no workspace, and answer
404. Slugs are not secret: creating or renaming a workspace answers 409 `slug-taken` for a slug
any workspace has or had, so a signed-in account can tell which slugs exist, and a slug alone
reads nothing. Removing a member takes effect at their next request: their sessions
no longer reach the workspace, and their API tokens for it are deleted.

## Member invitations

A member invitation is a link an owner or admin creates for a role they manage,
`<public URL>/join#<secret>`, valid seven days and once: the first signed-in account that
redeems it joins with that role. It works only while its creator is active and still manages
that role. It creates no account, so that no workspace admin goes around the allowlist, and its
email is a label for whoever created it. Its secret is drawn and stored like an account
invitation's, SHA-256 only, and redeemed by a single `UPDATE`; an account that is a member
already gets its membership back and leaves the link unused. Opening the link joins nothing:
the page first shows the workspace's name and the role, which `POST /api/v1/membership-previews`
answers for the secret in its body, then joins on a click on *Join*, or, for someone signed
out, on the click on a login provider below that same name and role. A look-alike workspace's
link therefore cannot make a person a member, and collect what they enter there, without them
seeing whose workspace it is.

## Repositories and stays

A repository's stays in workspaces decide what each workspace reads of it:

```mermaid
flowchart TB
  subgraph time["one repository over time"]
    direction LR
    s1["stay in workspace A<br/>attached, then detached"] --> gap["held by none:<br/>no work"] --> s2["stay in workspace B<br/>attached now"]
  end
  s1 -.->|"A reads the log of this stay alone,<br/>and its own runs"| A["workspace A"]
  s2 -.->|"B reads the log of this stay,<br/>its own runs and the forge now"| B["workspace B"]
```

A workspace attaches repositories through one of its
[forge connections](/workflow/forge-connections/#listing-what-a-connection-reaches), at
`POST /api/v1/workspaces/{slug}/repositories`, which takes up to a hundred paths and attaches all of
them or none, 200 at most in a workspace. It refuses a repository the connection does not reach, and one to manage that the
connection's account does not administer: owning a workspace gives nobody a repository the forge
does not. A unique index keeps one managing workspace per repository, the first to attach it; another
gets 409 `held-elsewhere`, which does not name the first. Several workspaces may attach one
repository as context: the agents of the projects they put it in read its mirror, and the workspaces
see nothing of its tickets.

A workspace lists only the repositories it holds, and its owners and admins detach them. It reads of
each one it manages what the log recorded from the moment
it attached it until it detached it: tickets, runs, messages and who read them, and events from
before, or while another workspace held it, stay out. A run and a broker message belong to the
workspace they were charged to, which their `run.started`, `run.ended` and `message.posted` events
name in `workspaceId`: that workspace reads them, and no other, whatever stay they fall in, so a run
started while the repository changed hands shows with the plan and credential it ran under. Only an
event that names no workspace falls back on the stays. What the forges say now, a ticket's label,
title, pull request and who set it `ready`, it reads only of the repositories it holds: of one it
detached, it reads the log alone, inside its stays. A ticket shows while the forge tracks it in a
repository the workspace holds, or once the log names it inside a stay, and its state, questions,
escalation reason and branch come from the log inside the stays: a former holder sees it as it stood
when it left, a new holder nothing of what came before. A project belongs to one workspace, and
shows with the repositories of it that workspace holds or held; `View` in
[ui/src/view.rs](https://github.com/therealm-tech/fournil/blob/main/ui/src/view.rs) is the one place
handlers read the index and the forges' snapshot through, and it applies these bounds. An event
about no repository, such as a budget's spent day, belongs to no workspace. For a viewer, the
API itself withholds a ticket's questions and escalation reason, the free-text fields of events,
broker messages and transcripts (403), and keeps the codes.

## Projects

A project groups repositories of one workspace, managed or context, and a repository may be in
several. A ticket belongs to every project of its repository:

```mermaid
flowchart LR
  subgraph shop["project Shop"]
    api["acme/api"]
    web["acme/web"]
  end
  subgraph payments["project Payments"]
    billing["acme/billing"]
  end
  lib["acme/lib<br/>in both"]
  shop --- lib
  payments --- lib
  ticket(["ticket of acme/lib"]) -->|"reads, messages,<br/>may depend on"| shop
  ticket -->|"reads, messages,<br/>may depend on"| payments
```

Its runs read the [mirrors](/architecture/runs/#mirrors) of these projects' repositories and no
other, post and read on the [broker](/architecture/broker/) there, and it may
[depend](/workflow/ticket-lifecycle/#depending-on-another-ticket) on a ticket of any. A ticket of
`acme/api` reaches `acme/lib`, and not `acme/billing`.

A workspace starts with a default project, which it renames and never deletes, and has 50 at most,
each with a name of its own whatever the case. The database keeps one default per workspace. A
repository attached joins the default project, and so does one left in none, by a choice of its
projects or by the deletion of its last one.

Taking a repository out of a project is refused, with 409 `run-in-progress`, while a run of the
workspace is in progress on it; deleting a project is refused while one is on any of its
repositories. A ticket whose author has not started, in
`spec-check`, `blocked` or `queued`, and that depends on one it no longer shares a project with, goes to
`needs-human` when Fournil next checks its dependencies. One further on goes on: its dependencies were
merged already. The next run of a ticket resumes no session of a run that read a repository, or the
messages of a project, out of its reach since: it starts from the issue, with what the forge
showed that sends it back to work, the questions and their answers, the changes requested or the CI's
failures. The broker does not hand it again the messages the earlier run had read. A repository detached stays in its projects, so that the workspace
finds its past tickets where they were, and joins the default one alone when it is attached again.

## The workspace a ticket runs for

`fournil standalone` works a ticket for the workspace that holds its repository when the tick reads it:
before each pass the scheduler reads, through the `Workspaces` port that
[fournil/src/workspaces.rs](https://github.com/therealm-tech/fournil/blob/main/fournil/src/workspaces.rs) implements over the database, which
workspace holds each repository, with its defaults and profiles. A repository no
workspace manages gets no work, and a workspace whose defaults lack a model for some role starts
nothing and moves no ticket, without sending any to a person; each is logged once, at `info`.
The board of such a workspace says so, from the `defaultModels` of its projects.

A ticket's attempts, its spending and the session its next run resumes come from the runs of the
workspace that holds its repository now: those charged to it, and those that recorded no
workspace but started during its current stay. A ticket whose repository changes workspace keeps
its label, its branch and its pull request, and starts its next run from the issue, in a session
of its own: no conversation made under the former workspace, and no answer given to one of its
questions, reaches the new one, and its attempts and spending start from zero there. Its reviewer reads the pull request again too:
an approval under the former workspace enables no auto-merge. The former
workspace's runs counted against that workspace's own budget already, and setting `ready`
resets the count anyway, so moving a repository frees nothing a maintainer could not.

## Deleting a workspace

Deleting a workspace records, in the transaction that deletes it, one row of `repository_purges` per
stay of a repository in it: the repository, and when the stay began and ended. The scheduler
takes the pending purges before each tick
([fournil/src/purge.rs](https://github.com/therealm-tech/fournil/blob/main/fournil/src/purge.rs)):
it cancels the workspace's runs still going, on any repository since each may copy the mirror of
this one, and leaves the rest to a later pass until they ended; then it erases from the database each
run the workspace made there, manifest, bundle and transcript, and the runner's mirror it kept for
the workspace; then it marks the purge done. Each publisher erases by itself, within a minute, its
clone of a repository the workspace no longer manages. A run's manifest records the workspace its budget counts against, which is how a purge
tells the deleted workspace's runs from those another workspace made since. A run that recorded no
workspace counts as the deleted workspace's when it started on the repository during the stay. A
purge that fails is taken again on the next pass, and erasing what is already gone changes nothing.
