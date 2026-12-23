---
title: Follow the tickets
description: "The Tickets page, the board, and the same lists through the API."
sidebar:
  order: 3
---

## Tickets

*Tickets* lists every issue of the workspace's repositories that received `fournil::ready`, in any
state, the open ones unless asked otherwise, filtered by state, profile and repository: each with
its profile, what it spent against its budget in the profile's unit, and its attempts. Runs with no
price never count as nothing against a budget in dollars: they show apart. A closed ticket keeps the
profile its latest run counted against.

## Board

*Board* shows the open tickets of a project, those waiting on a person first, with what the
project spent today and the slots its repositories use. *Live flow* draws the same tickets on
their way from the queue to the merge, beside the latest merged ones.

## Through the API

The same lists are `GET /api/v1/workspaces/<slug>/tickets`, filtered by `projectName`,
`repositoryId`, `state`, `attention` for the tickets waiting on a person, `profileName`, `defaults`
naming the tickets on the workspace defaults, and `q`, part of a title or an issue number; one
ticket is `GET /api/v1/workspaces/<slug>/tickets/<ticketId>`. The reference at `/docs` on the UI's
address gives every field, and [Call the API from a script](/use/api/) says how to authenticate.

What the states mean, and what moves a ticket between them, is the
[ticket lifecycle](/workflow/ticket-lifecycle/).
