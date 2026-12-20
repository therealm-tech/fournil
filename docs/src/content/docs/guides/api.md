---
title: Call the API from a script
description: "API tokens and the public API."
sidebar:
  order: 8
---

A script calls the API with an API token. Create one in the UI, under *API tokens*, for one of
your workspaces: it is shown once, and expires after 1 to 90 days. Send it in the
`Authorization` header:

```sh
curl -H "Authorization: Bearer $FOURNIL_TOKEN" https://fournil.example.com/api/v1/workspaces/acme/repositories
```

A token reads its workspace with your role there, and no other. It manages nothing: that takes
a browser session. Revoke it from the same page; changing the password keeps it working, and
leaving the workspace deletes it.

The reference of every endpoint is at `/docs` on the UI's address, and its OpenAPI document at
`/openapi.json`. How tokens are checked is in [Sign-in and tokens](/architecture/sign-in/#api-tokens).
