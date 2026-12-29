---
title: Ticket lifecycle
description: "A ticket's states, what moves it between them, and how a person stays in control."
sidebar:
  order: 1
---

A ticket is an issue that a maintainer, an account with triage access or more, labelled
`fournil::ready`: that label is the only start signal. What it takes to run, its models and its
budget, comes from its [workspace](/workflow/models-and-budgets/); what Fournil may do with it, such
as merging it, from the repository's [settings](/use/workspaces/#repositories).

A ticket's state is a single `fournil::<state>` label on its issue. Each adapter keeps it single
when it sets a state, as GitLab's scoped labels also do on the tiers that offer them, and an issue
a person leaves with several is in the state labelled last.

```mermaid
stateDiagram-v2
  state "ready" as ready
  state "spec-check" as specCheck
  state "waiting-user" as waitingUser
  state "blocked" as blocked
  state "queued" as queued
  state "running" as running
  state "publishing" as publishing
  state "ci" as ci
  state "review" as review
  state "merging" as merging
  state "awaiting-merge" as awaitingMerge
  state "needs-human" as needsHuman

  [*] --> ready : a maintainer labels the issue
  ready --> specCheck
  specCheck --> waitingUser : questions
  specCheck --> blocked : dependency not merged
  specCheck --> queued
  waitingUser --> specCheck : trusted reply to a spec question
  waitingUser --> running : trusted reply to an author question
  blocked --> queued : re-evaluated every tick
  specCheck --> needsHuman : dependency sharing no project, the ticket's budget spent or no outcome
  blocked --> needsHuman : dependency not planned or sharing no project
  queued --> needsHuman : dependency not planned or sharing no project
  queued --> running : slot free
  running --> waitingUser : needs_input
  running --> publishing : done
  running --> needsHuman : nothing_to_do, attempts or the ticket's budget spent
  running --> running : failed
  running --> ci : flaky, CI rerun
  publishing --> ci : pull request opened
  publishing --> running : rebase conflict
  ci --> review : green or no CI
  ci --> running : red
  ci --> needsHuman : CI pending past its timeout
  review --> running : request_changes
  review --> ci : approve, for an earlier head
  review --> merging : approve, auto-merge on
  review --> awaitingMerge : approve, auto-merge off
  review --> needsHuman : needs_human or no verdict
  merging --> ci : clean rebase, or a head the review did not approve
  merging --> running : conflict
  merging --> needsHuman : sensitive path touched
  merging --> awaitingMerge : anyone else requests changes
  merging --> [*] : merged, issue closed
  awaitingMerge --> running : a maintainer requests changes
  awaitingMerge --> [*] : a person merges
  needsHuman --> ready : a maintainer labels it ready again
  note left of needsHuman
    from any other state: an issue edited after ready,
    conflicting or unknown profile labels,
    a model that cannot be opened, or a budget on a model with no price
  end note
```

The person stays in control through the labels:

- **`ready` is the only step a person must take**, and it starts the ticket from scratch, with a
  new session, including when set again on a ticket in `needs-human`.
- **Removing the `fournil::*` label cancels the ticket**: the run is stopped and its slot freed.
- **`needs-human` is final for Fournil.** Nothing but a person setting `ready` again moves the
  ticket out of it.
- **What the workspace cannot run sends the ticket to `needs-human` from any other state**: two
  profile labels a maintainer applied, one naming no profile, a model whose credential cannot be
  opened, or a budget on a model that has no price.
- **Editing the issue after `ready` sends the ticket to `needs-human` from any other state**, and
  stops its run, when anyone below triage access, or a GitHub bot, changes the title or the body: agents read both
  again at each step, and a maintainer agreed to another text. A maintainer reads the issue again and
  sets `ready`. Their own edits stop nothing. Neither does an edit once the pull request is merged.

A maintainer's change request on the pull request sends the ticket back to `running` from `ci`,
`review`, `merging` or `awaiting-merge`, like the reviewer's. It stops a review under way,
since a ticket has one run at a time, and the author starts at the next pass. Every return to `running` after a
`failed`, a red CI, a change request or a conflict is a new attempt: with no attempt or budget
left, the ticket goes to `needs-human` instead.

Anyone else's change request starts no run and Fournil gives its text to no agent: anyone can request
changes on a public repository. It still keeps auto-merge off, or turns it off from `merging`, and the
ticket waits in `awaiting-merge` for a person to merge, even once the request is dismissed. A
maintainer who agrees with it requests the changes in their own name.

A run resumed with the user's answers, or after Fournil stopped under it, continues the same
attempt.

The spec check runs before the dependency check, so its questions reach a maintainer while the
ticket waits for its dependencies rather than after.

## The order tickets start in

A repository's free slot goes to the most urgent `queued` ticket, by the
[priority labels](/use/workspaces/#repositories) its workspace ranked for the repository. A ticket
with several takes the most urgent of them, and one with none comes after every ticket that has one.
Between two tickets of the same rank, the one whose `fournil::ready` was applied first starts first,
and setting it again sends the ticket behind the others of its rank.

A priority label counts whoever applied it, an issue template or a bot included, and a label changed
on the forge counts from the next pass. Ranks also compare between the repositories of a workspace,
first with first. A workspace's priorities change nothing to the turn of the others.

A rank orders starts, and does nothing else:

- it interrupts no run, and sets aside no part of a budget: two tickets that start together share
  what is left of the day, whatever their ranks;
- a ticket with no priority label waits as long as more urgent ones keep coming for the slots of its
  repository;
- it does not pass to dependencies: a ticket an urgent one depends on needs the label too.

The concurrency limit counts the tickets in `running`. The spec check and the review take no slot,
and a ticket sent back to `running` from `ci`, `review`, `merging` or `awaiting-merge` takes its slot
back without waiting in `queued`: finishing a change already under way comes before starting a new
one.

## The quotas of the workspace's creator

Whoever created the workspace has a [quota](/operate/accounts/#quotas) of runs at once, over all the
workspaces they created. Every run counts, the spec check's and the reviewer's included. A ticket
whose next run would go past it waits in its state, with its slot if it has one, and starts at a later
pass, once another run has ended. It uses up no attempt.

A run that lasts longer than the quota allows is stopped, and ends as `timed_out`. That counts as an
attempt: the next run goes on in the same session, told why the last one stopped, and the ticket goes to
`needs-human` once it has no attempt left. Each run has a time of its own, from the moment its engine
started.

## Depending on another ticket

A `Depends-on:` line lists the tickets to merge first: `#12` in the same repository,
`owner/repo#12` on the same forge, or the issue's full URL on another forge. A dependency must
be in a repository that shares a [project](/workflow/workspaces/#projects) with the ticket's; one
that shares none, a repository taken out of the project since included, sends the ticket to `needs-human`. It is satisfied
when its issue is merged, whatever the repository, and nothing else about it counts: a ticket whose
dependency nobody set `ready` stays `blocked` until a person merges it or labels it.

```mermaid
flowchart TD
  check{"each dependency"} -->|"merged"| ok["satisfied"]
  check -->|"open"| wait["blocked, re-evaluated every tick"]
  check -->|"closed as not planned"| human["needs-human"]
  check -->|"shares no project with the ticket"| human
  wait -->|"past stuck_after"| stuck["ticket.stuck, sent once"]
  ok --> queued["queued once all are satisfied"]
```

### A ticket blocked for too long

A ticket that stays `blocked` for [`timing.stuck_after`](/reference/configuration/#timing) makes
Fournil send one `tech.therealm.fournil.ticket.stuck` event, which the
[notifier](/architecture/components/#notifier) posts to the workspace's [webhooks](/use/workspaces/#webhooks):

> **acme/shop#42 has been blocked since 2026-12-06 09:30 UTC**
> - Waiting for platform/auth#3 to be merged

Its `blockedSince` is when `fournil::blocked` was last applied, read from the issue's history on the
forge, and its `waitsOn` lists the dependencies not merged. The ticket does not move: it is queued
once they are merged, as any blocked ticket is. Until then it shows as *Stuck* among [what needs a
person](/use/tickets/#what-needs-a-person). One that leaves `blocked` and comes back counts from
its new label, and can be reported again.

## Asking the user

An agent that lacks information ends its run with `needs_input`. Fournil posts the questions as an
issue comment mentioning whoever set the ticket `ready`, sets `waiting-user`, and keeps the
transcript. A reply counts when it comes after the question from a maintainer; Fournil then resumes the
same session with it. The issue's author counts only with triage access or more, since anyone can open
an issue on a public repository: a maintainer who agrees with their reply says so in a comment of
their own, with the answer, which is all the agent reads. Reminders go out at a set interval, counted from the question or the last
reminder, and closing the issue after a set number of days is an option, off by default. Each
comment Fournil posts carries a hidden marker, so its own comments never count as a reply, and a
question a crash left unposted is posted on the next tick. The interval is
[`timing.reminder_interval`](/reference/configuration/#timing), the delay before closing
`timing.close_unanswered_after`.

```mermaid
sequenceDiagram
  participant A as agent
  participant S as scheduler
  participant F as issue
  actor P as maintainer

  A-->>S: needs_input, with questions
  S->>F: comment the questions, mentioning who set ready
  S->>F: label waiting-user
  loop every reminder_interval with no reply
    S->>F: comment a reminder
  end
  P->>F: reply
  S->>A: resume the same session with the reply
  S->>F: label spec-check or running
```

## Recovering from a crash

The scheduler derives everything from the forge and the database, so a restart
is an ordinary tick. Every transition sets the label first and acts after, and each state's
handler does what its state needs when it finds it undone:

- a run still going is waited for; those of a Fournil that stopped ended with it;
- a `running` or `spec-check` ticket whose last run has no end resumes that run's session from
  the transcript in the artifact store, and one with no run at all starts one;
- a `publishing` ticket whose bundle is complete is published again, which is idempotent;
- a `review` ticket with no verdict since the author's last run starts a review, and a verdict
  is posted once.

Leaving `waiting-user` is the one exception: the resumed run is asked for before the label moves, so
that the answers are never lost, and a `waiting-user` ticket whose last run is newer than its
question moves its label on.
