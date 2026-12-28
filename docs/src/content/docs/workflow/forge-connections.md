---
title: Forge connections
description: "The forge accounts a workspace connects, how their credentials are checked, sealed and watched."
sidebar:
  order: 3
---

A forge connection is a forge account a workspace brings: a GitHub App it creates for itself, a
GitHub fine-grained personal access token, or a GitLab project, group or personal access token on
an instance. Owners and admins add,
rename, renew and delete them under *Forge connections*, through
`/api/v1/workspaces/{slug}/forge-connections`; members and viewers get 403, and no workspace
reads another's. Each lives in `forge_connections`, with the account and scopes the forge gave
for its token, its expiry, when it was last checked and, when it no longer serves, why. Every repository a workspace attaches is
reached through one of its connections, and through no other workspace's.

```mermaid
flowchart TD
  admin["owner or admin"] -->|"token, once"| api["fournil ui"]
  api -->|"who is this token?"| forge["GitHub or GitLab"]
  api -->|"sealed token, account, scopes, expiry"| db[("forge_connections")]
  run["scheduler"] -->|"connections checked over an hour ago"| db
  run -->|"who is this token? what does it reach?"| forge
  run -->|"repositories each connection reaches"| db
  run -->|"repositories of an unusable connection, switched to another"| db
  run -->|"connection.expiring, connection.replaced"| log["event log"]
  log --> notifier["notifier: chat webhooks"]
```

## Creating a GitHub App

A GitHub App acts as itself: its pull requests come from the app, so any person can review them,
and it reaches only the repositories it is installed on. The workspace creates its own through
GitHub's [manifest flow](https://docs.github.com/en/apps/sharing-github-apps/registering-a-github-app-from-a-manifest):

```mermaid
sequenceDiagram
  participant B as Browser
  participant G as GitHub
  participant U as fournil ui
  B->>G: POST /settings/apps/new or /organizations/{org}/settings/apps/new, the manifest, state
  G->>B: the person confirms, 302 to /w/{slug}/connections/github-app?code&state
  B->>B: state matches the one this tab sent
  B->>U: POST forge-connections, kind githubApp, manifestCode
  U->>G: POST /app-manifests/{code}/conversions
  G->>U: the app's id, slug and private key
  U->>G: GET /app, signed as the app
  U->>U: seal the private key, keep the id
```

The manifest names the app `fournil-<slug>` unless the person changes it, makes it private, gives
it no webhook, and asks the permissions the adapter uses: read and write on contents, issues, pull
requests, actions and workflows, read on checks, commit statuses and metadata. The browser keeps
the state, 32 random bytes, in the tab's session storage with the workspace, and sends the code on
only when GitHub returns the same state to the same workspace, so a link carrying someone else's
code creates nothing; the page then takes the code out of the address bar. The code works once,
within the hour. The API refuses a name already taken before it spends the code, then turns it into
the app's private key and discards the client secret and webhook secret GitHub returns with it.
GitHub gives the key once, so the connection keeps it whatever GitHub then says of the app: unusable
with the reason when the app lacks a permission, checked again within seconds when GitHub does not
answer. GitHub counts each conversion against the calls it allows the server's address without
credentials, so the whole instance makes at most 5 in 10 minutes, besides the
[checks' limits](#checking-a-credential).

Whoever owns the app on GitHub, the organization or the person who created it, manages it there:
generates keys, changes its permissions, adds a webhook. An app on a person's account stays theirs
when they leave the workspace; one on an organization stays with its owners. The connection's page then links to the app's installation,
on the accounts whose repositories it reaches. A new private key, generated in the app's settings
on GitHub, replaces the stored one through *Edit*.

## Checking a credential

A token is checked before it is saved, and nothing is saved when the forge refuses it:

- **GitHub App**: a JWT signed with the private key, `GET https://api.github.com/app` as the app,
  gives its slug and its permissions; an app lacking one the adapter uses is refused, naming it.
  An app's key never expires.
- **GitHub token**: only a fine-grained token, `github_pat_…`, is taken; a classic one is refused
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

## Listing what a connection reaches

`fournil ui` cannot open a credential, so the scheduler lists what each connection reaches,
for the UI to offer: the repositories a GitHub App is installed on, those a GitHub token's account
reaches, or the projects a GitLab token is a member of, archived ones left out, 5,000 at most.
`connection_repositories` keeps each path, with whether the credential's owner administers it: always
for an app, which only an administrator installs, with the admin role for a GitHub token, and with the
Maintainer role on GitLab.

The listing runs apart from the ticks, so a slow forge holds up no ticket. Every five seconds it
takes the connections due for a list, five at once. A list holds for ten minutes, or one while it is
empty, as an app's is until it is installed. A forge that does not answer within a minute is asked
again a minute later, and the last list stays. One that refuses the credential makes the list worth
nothing: no repository is attached from it until the forge gives another. Neither is one from a list
over an hour old, nor through a connection marked unusable.

`GET /api/v1/workspaces/{slug}/forge-connections/{id}/repositories` returns the list, with what the
workspace already attached each repository as, and whether another workspace manages it, never
which.

## Sealing a credential

A token, or an app's private key, is sealed as a model provider's credential is
([Sealing a credential](/workflow/models-and-budgets/#sealing-a-credential)): with HPKE to the
public key of `model_providers.public_key_file`, with associated data that starts
`fournil-forge-connection` and names the workspace, the connection, its kind and its forge URL;
an app's id sits beside it, in the clear. `fournil ui` holds the public key only: it seals the
credential it has just checked and cannot open a stored one. A credential copied to another
connection, another workspace or a provider's row does not open there.
It enters through the API and never leaves it: no answer, log, error or event carries it. Without
the public key, every change to a connection answers 409 `no-credentials-key`.

After a [rotation](/operate/deploy/#rotating-the-credentials-key-pair), the scheduler seals
again to the current public key, before each tick, the credentials a previous private key opens, as it
does for model credentials.

## Watching a token

Beside the ticks, every five seconds, the scheduler asks the forges again, all at once, about
the connections last checked over an hour ago, 20 at most, the oldest first. One whose forge refused a call since
(a 401 or a 403) is asked again as soon as its last check is over five minutes old, so a revoked token
is found at the first call it fails. So is one that no longer serves while repositories wait for it. A check that takes over 15 seconds
is left behind, and a slow forge holds up no tick. A forge
that refuses the token, an instance no longer in `allowed_hosts`, or a token none of the operator's
private keys opens marks the connection unusable, with the reason the UI shows; a forge that does not answer
in time, or says it is asked too much, leaves it as it was until its next check. What a check learns is recorded only if the
connection still holds the token it checked, so a token renewed meanwhile keeps what its own check
found. Without `model_providers.private_key_file`, no token is opened and none is checked.

A connection whose token expires within 14 days, then within 3, gets one
`tech.therealm.fournil.connection.expiring` event each time, from `/fournil/puller`, which the
[notifier](/architecture/components/#notifier) posts to the chat webhooks; a renewed token, or a
new expiry, starts them again. The UI shows owners and admins, on the board, which connections
are unusable or expire within 14 days.

## Switching to another connection

An attached repository uses one connection. When that connection becomes unusable, Fournil switches
the repository, before the next tick, to another connection of the same workspace. The other
connection must:

- be on the same forge, usable and not expired;
- reach the repository, in a list less than an hour old;
- administer it, when the workspace manages it.

A GitHub App goes before a token, then the oldest connection first. The repository keeps its
settings, its tickets and their attempts, and its runs go on. Fournil then acts on the forge as the
other connection's account, and says so with one
`tech.therealm.fournil.connection.replaced` event for each pair of connections, which the
[notifier](/architecture/components/#notifier) posts to the operator's chat webhooks. A connection that serves
again does not take its repositories back.

```mermaid
flowchart TD
  lost["a repository's connection is unusable"] --> other{"does another connection<br/>of the workspace reach it?"}
  other -->|"yes"| switched["the repository switches,<br/>its runs go on"]
  other -->|"no"| stopped["its runs stop with connection_unusable,<br/>no other starts"]
  stopped -->|"a renewed token, or a connection that reaches it"| again["its tickets go on,<br/>with the attempts they had"]
```

When two attempts to switch in a row find no other connection, Fournil stops the runs of the repository's tickets,
since nothing could publish what they do. They end as `connection_unusable`, which uses up no attempt, though what they
cost still counts in their budget.

A run reads every repository its workspace attaches, so none starts in the whole workspace until a
connection serves each of them, or the ones left out are detached. The runs already going on the other
repositories finish. The *Repositories* page shows which connection is unusable.

Only an unusable connection is replaced. One whose credential works but which no longer reaches a
repository, such as an app uninstalled from an account, keeps it.

## Deleting a connection

Deleting a connection erases its credential. In the same transaction, the repositories another
connection of the workspace reaches [switch to it](#switching-to-another-connection), and the others
are detached. No event says so: the person who deletes it confirmed it. Fournil cancels their runs at its next tick. The confirmation says how many do each.
