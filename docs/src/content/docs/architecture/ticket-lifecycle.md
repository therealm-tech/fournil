---
title: Ticket lifecycle
description: "A ticket's states, what moves it between them, and how a person stays in control."
sidebar:
  order: 3
---

A ticket is an issue that a maintainer, an account with triage access or more, labelled
`fournil::ready`, and that has a milestone. What it takes to run, its models and its budget, comes
from its [workspace](/architecture/models-and-budgets/); what Fournil may do with it, such as
merging it, from the repository's [configuration](/reference/configuration/#projectsrepositories).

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
  specCheck --> blocked : dependency or milestone not ready
  specCheck --> queued
  waitingUser --> specCheck : trusted reply to a spec question
  waitingUser --> running : trusted reply to an author question
  blocked --> queued : re-evaluated every tick
  specCheck --> needsHuman : dependency outside the project or budget spent
  blocked --> needsHuman : dependency not planned or outside the project
  queued --> needsHuman : dependency not planned or outside the project
  queued --> running : slot free
  running --> waitingUser : needs_input
  running --> publishing : done
  running --> needsHuman : nothing_to_do, attempts or budget spent
  running --> running : failed
  running --> ci : flaky, CI rerun
  publishing --> ci : pull request opened
  publishing --> running : rebase conflict
  ci --> review : green or no CI
  ci --> running : red
  ci --> needsHuman : CI pending past its timeout
  review --> running : request_changes
  review --> merging : approve, auto-merge on
  review --> awaitingMerge : approve, auto-merge off
  review --> needsHuman : needs_human
  merging --> ci : clean rebase
  merging --> running : conflict
  merging --> needsHuman : sensitive path touched
  merging --> [*] : merged, issue closed
  awaitingMerge --> running : a person requests changes
  awaitingMerge --> [*] : a person merges
  needsHuman --> ready : a maintainer labels it ready again
  note left of needsHuman
    from any other state: conflicting or unknown profile labels,
    a model that cannot be opened, or a dollar budget on a model with no price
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
  opened, or a dollar budget on a model that has no price.

A person's change request on the pull request sends the ticket back to `running` from `ci`,
`review`, `merging` or `awaiting-merge`, like the reviewer's. Every return to `running` after a
`failed`, a red CI, a change request or a conflict is a new attempt: with no attempt or budget
left, the ticket goes to `needs-human` instead.

A run resumed with the user's answers, or after Fournil stopped under it, continues the same
attempt.

The concurrency limit counts the tickets in `running`. The spec check and the review take no
slot, and a ticket sent back to `running` from `ci`, `review`, `merging` or `awaiting-merge`
takes its slot back without waiting in `queued`: finishing a change already under way comes
before starting a new one.

The spec check runs before the dependency check, so its questions reach the author while the
ticket waits for its dependencies rather than after.

## Depending on another ticket

A `Depends-on:` line lists the tickets to merge first: `#12` in the same repository,
`owner/repo#12` on the same forge, or the issue's full URL on another forge. A dependency must
belong to the ticket's project; one outside it sends the ticket to `needs-human`. It is satisfied
when its issue is merged, whatever the repository.

Each repository works on its own lowest open milestone. A ticket whose dependency sits in a
milestone that is not active yet stays `blocked`; once it has waited longer than
[`timing.stuck_after`](/reference/configuration/#timing), Fournil sends `MilestoneStuck`.

```mermaid
flowchart TD
  check{"each dependency"} -->|"merged"| ok["satisfied"]
  check -->|"open, its milestone active"| wait["blocked, re-evaluated every tick"]
  check -->|"open, its milestone not active yet"| stuck["blocked; MilestoneStuck past stuck_after"]
  check -->|"closed as not planned"| human["needs-human"]
  check -->|"outside the ticket's project"| human
  ok --> queued["queued once all are satisfied"]
```

## Asking the user

An agent that lacks information ends its run with `needs_input`. Fournil posts the questions as an
issue comment mentioning the author, sets `waiting-user`, and keeps the transcript. A reply counts
when it comes after the question from the issue's author or a maintainer; Fournil then resumes the
same session with it. Reminders go out at a set interval, counted from the question or the last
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
  actor P as issue author or maintainer

  A-->>S: needs_input, with questions
  S->>F: comment the questions, mentioning the author
  S->>F: label waiting-user
  loop every reminder_interval with no reply
    S->>F: comment a reminder
  end
  P->>F: reply
  S->>A: resume the same session with the reply
  S->>F: label spec-check or running
```

## Recovering from a crash

The scheduler derives everything from the forge, the artifact store and the runner, so a restart
is an ordinary tick. Every transition sets the label first and acts after, and each state's
handler does what its state needs when it finds it undone:

- a run the runner still reports alive is reattached;
- a `running` or `spec-check` ticket whose last run has no end resumes that run's session from
  the transcript in the artifact store, and one with no run at all starts one;
- a `publishing` ticket whose bundle is complete is published again, which is idempotent;
- a `review` ticket with no verdict since the author's last run starts a review, and a verdict
  is posted once.

Leaving `waiting-user` is the one exception: the resumed run starts before the label moves, so
that the answers are never lost, and a `waiting-user` ticket whose last run is newer than its
question moves its label on.
