---
title: Forge connections
description: "The forge accounts a workspace connects, how their tokens are checked, sealed and watched."
sidebar:
  order: 3
---

A forge connection is a forge account a workspace brings: a GitHub fine-grained personal access
token, or a GitLab project, group or personal access token on an instance. Owners and admins add,
rename, renew and delete them under *Forge connections*, through
`/api/v1/workspaces/{slug}/forge-connections`; members and viewers get 403, and no workspace
reads another's. Each lives in `forge_connections`, with the account and scopes the forge gave
for its token, its expiry, when it was last checked and, when it no longer serves, why. The forges
Fournil polls and the repositories it runs on are the operator's
[`[forges]`](/reference/configuration/#forgesname).

```mermaid
flowchart TD
  admin["owner or admin"] -->|"token, once"| api["fournil ui"]
  api -->|"who is this token?"| forge["GitHub or GitLab"]
  api -->|"sealed token, account, scopes, expiry"| db[("forge_connections")]
  run["fournil standalone, each tick"] -->|"connections checked over an hour ago"| db
  run -->|"who is this token?"| forge
  run -->|"connection.expiring, 14 then 3 days before"| log["event log"]
  log --> notifier["notifier: chat webhooks"]
```

## Checking a token

A token is checked before it is saved, and nothing is saved when the forge refuses it:

- **GitHub**: only a fine-grained token, `github_pat_…`, is taken; a classic one is refused
  before any request. `GET https://api.github.com/user` gives the account, and the
  `github-authentication-token-expiration` header the expiry.
- **GitLab**: `GET {url}/api/v4/personal_access_tokens/self` gives the scopes and the expiry, at
  midnight UTC of its date; a revoked or inactive token, or one without the `api` scope, is
  refused. `GET {url}/api/v4/user` gives the account. The instance URL is refused before any
  request unless it is `https://`, carries no user, query or fragment, and its host and port match
  [`allowed_hosts`](/reference/configuration/#allowed_hosts): a workspace admin cannot point
  Fournil at an internal service the operator did not name.

A check follows no redirect, and each of its requests gives up after ten seconds; an answer over
64 KiB, or an account or scopes no forge gives, is treated as no answer. A refusal is a 422 on `credential`,
a forge that does not answer a 502 `forge-unavailable`. Checks share the UI's limiter with the
[model providers'](/workflow/models-and-budgets/#proving-a-credential): 10 per account and 20 per
workspace in 10 minutes. Renaming a connection checks nothing; a new token is checked as a
first one is, and replaces the account, scopes and expiry with what the forge says of it.

## Sealing a token

A token is sealed as a model provider's credential is
([Sealing a credential](/workflow/models-and-budgets/#sealing-a-credential)): with HPKE to the
public key of `model_providers.public_key_file`, with associated data that starts
`fournil-forge-connection` and names the workspace, the connection, its kind and its forge URL. `fournil ui`
holds the public key only: it seals the token it has just checked and cannot open a stored one.
A token copied to another connection, another workspace or a provider's row does not open there.
It enters through the API and never leaves it: no answer, log, error or event carries it. Without
the public key, every change to a connection answers 409 `no-credentials-key`.

After a [rotation](/operate/deploy/#rotating-the-credentials-key-pair), `fournil standalone` seals
again to the current public key, before each tick, the tokens a previous private key opens, as it
does for model credentials.

## Watching a token

Before each tick, `fournil standalone` asks the forges again, all at once, about the connections last
checked over an hour ago, 20 a tick at most, the oldest first. A check that takes over 15 seconds
is left behind, so a forge that is slow, or slow on purpose, holds up no tick for long. A forge
that refuses the token, an instance no longer in `allowed_hosts`, or a token none of the operator's
private keys opens marks the connection unusable, with the reason the UI shows; a forge that does not answer
in time leaves it as it was until the next hour. What a check learns is recorded only if the
connection still holds the token it checked, so a token renewed meanwhile keeps what its own check
found. Without `model_providers.private_key_file`, no token is opened and none is checked.

A connection whose token expires within 14 days, then within 3, gets one
`tech.therealm.fournil.connection.expiring` event each time, from `/fournil/puller`, which the
[notifier](/architecture/components/#notifier) posts to the chat webhooks; a renewed token, or a
new expiry, starts them again. The UI shows owners and admins, on the board, which connections
are unusable or expire within 14 days.
