---
title: Call the API from a script
description: "API tokens and the public API."
sidebar:
  order: 7
---

A script calls the API with an API token. Create one in the UI, under *API tokens*, for one of
your workspaces: it is shown once, and expires after 1 to 90 days. Send it in the
`Authorization` header:

```sh
curl -H "Authorization: Bearer $FOURNIL_TOKEN" https://fournil.example.com/api/v1/workspaces/acme/repositories
```

A token reads its workspace with your role there, and no other. With *May create tickets*, it also
[opens tickets](#open-a-ticket) there. It manages nothing: that takes a browser session. Revoke it from the same page; changing the password keeps it working, and
leaving the workspace deletes it.

## Open a ticket

`POST /api/v1/workspaces/<slug>/tickets` opens an issue in a repository the workspace manages, for a
member, an admin or an owner:

```sh
curl -H "Authorization: Bearer $FOURNIL_TOKEN" --json @ticket.json https://fournil.example.com/api/v1/workspaces/acme/tickets
```

```json
{
  "repositoryId": "github.com:acme/shop",
  "title": "Add a currency to prices",
  "description": "The checkout needs it to show the right symbol.",
  "acceptanceCriteria": ["GET /prices returns each price with an ISO 4217 currency code"],
  "dependsOn": ["github.com:acme/billing#12"]
}
```

`GET /api/v1/workspaces/<slug>/repositories?usage=managed` gives the repositories' `id` and their
projects. The answer is the issue's `url`, and the `id` another ticket's `dependsOn` takes. The issue
has no `fournil::*` label, so it is no ticket of the board until a maintainer sets `fournil::ready`.
[What is refused](/use/tickets-from-your-agent/#what-is-refused) is the same for an agent and for a
script.

:::caution[A call sent again opens a second issue]
After a 504 `ticket-unconfirmed`, an answer you lost, or an error page of a proxy in front of the UI, look
on the forge first. After any other error of the API, nothing was opened. A proxy in front should wait
90 seconds for the answer.
:::

An account opens 30 tickets in ten minutes at most, and a workspace 60; past that, the answer is a 429
with `Retry-After`.

## Reference

The reference of every endpoint is at `/docs` on the UI's address, and its OpenAPI document at
`/openapi.json`. How tokens are checked is in [Sign-in and tokens](/security/sign-in/#api-tokens).
