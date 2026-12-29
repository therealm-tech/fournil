---
title: Follow the tickets
description: "The board, the tickets, what needs a person, the history, and the same lists through the API."
sidebar:
  order: 3
---

## Board

*Board* shows the open tickets of a project, in two tables. *In progress* holds those Fournil works
on, the ones that need a person first. *Up next* holds those that wait their turn, in the
[order they start in](/workflow/ticket-lifecycle/#the-order-tickets-start-in), each with its priority
label, if any, and what it waits for: a slot in its repository, the tickets that block it, or the
next day when its budget is spent for today.

Above them, the board counts the open tickets, today's runs and the slots in use, what the project
spent today, the tickets merged in the last 7 days, and those that need a person. The buttons keep
the tickets of one state.

*Live flow* draws the same tickets on their way from the queue to the merge, beside the latest
merged ones.

## Tickets

*Tickets* lists every issue of the project's repositories that received `fournil::ready`, in any
state, the open ones unless asked otherwise, filtered by state, profile and repository, and found by
title or number: each with its profile, what it spent and its attempts. With a budget, the spend
shows against it, and a ticket that reached it gets no next attempt. Runs with no price show in
tokens, never as nothing spent. A closed ticket keeps the profile its latest run counted against.

A ticket's own page tells its history, from the label to the merge, beside its spend, its
dependencies and its runs.

## What needs a person

*Needs a person* lists the tickets Fournil cannot move alone, with why, since when, and a link to
the place on the forge where a person acts:

| Why | What happened | Next step |
| --- | --- | --- |
| Stuck | The ticket is [blocked for too long](/workflow/ticket-lifecycle/#a-ticket-blocked-for-too-long) | Move the ticket it waits on |
| Questions | An agent asked | Answer on the issue |
| Stopped | Fournil gave up | Fix the cause, then set `fournil::ready` again |
| To merge | The pull request is approved and auto-merge is off | Merge it |

## History

*History* lists what happened in the project, newest first: labels, questions, runs, reviews, pull
requests, messages and budgets. The buttons keep one kind of event; *Needs a person* keeps those a
person had to act on.

## Through the API

The same lists are `GET /api/v1/workspaces/<slug>/tickets`, filtered by `projectId`,
`repositoryId`, `state`, `since` for those that entered their state then or later, `attention` for
the tickets waiting on a person, `profileName`, `defaults` naming the tickets on the workspace
defaults, and `q`, part of a title or an issue number; one ticket is `GET /api/v1/workspaces/<slug>/tickets/<ticketId>`. The reference at `/docs` on the UI's
address gives every field, and [Call the API from a script](/use/api/) says how to authenticate.

[Write tickets from your agent](/use/tickets-from-your-agent/) says how to open one.

What the states mean, and what moves a ticket between them, is the
[ticket lifecycle](/workflow/ticket-lifecycle/).
