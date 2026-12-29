---
title: Threat model
description: "The assets Fournil protects, the attacks on them, and what stops each."
sidebar:
  order: 3
---

The assets Fournil protects, the attacks on each, and what stops them. The trust boundaries:

```mermaid
flowchart TB
  subgraph operator["operator side, a process each or all in fournil standalone"]
    run["puller, scheduler, publisher:<br/>the key to the stored credentials"]
    runner["runner: the engine's socket or the right to start pods,<br/>the key to the runs asked for"]
    broker["broker: its database role alone"]
    ui["web UI: the key that seals,<br/>the session key"]
    files[("configuration and the files it names")]
  end
  subgraph sandbox["run sandbox: the run's gateway token and broker token alone"]
    agent["agent"]
  end
  gateway["model gateway: the key to the credentials of the runs in flight"]
  db[("PostgreSQL: the runs' leases, credentials sealed")]
  subgraph outside["outside"]
    browser["browsers and API clients"]
    forges["forges: issues anyone may write"]
    internet["internet"]
  end
  browser -->|"session or API token, origin checked"| ui
  ui -->|"tickets to open, through the database"| run
  forges -->|"issues, comments, labels: untrusted text"| run
  runner -->|"bundle in, nothing out but the run's own files"| agent
  agent -->|"whatever the run reaches"| internet
  agent -->|"MCP with a run token"| broker
  agent -->|"model API with its gateway token, within its budget"| gateway
  run -->|"open, usage, close"| db
  run & runner & broker & ui -->|"a role each"| db
  gateway -->|"check, reserve, charge"| db
  gateway -->|"the workspace's credential"| providers["model providers"]
```

Under the local runner the sandbox is no boundary: the agent reads what Fournil's account reads
([Run sandbox](/security/sandbox/)).

| Asset | Attack | What stops it |
| --- | --- | --- |
| passwords | a copy of the database | Argon2id with a salt per hash; no password, link or token is stored in a form that signs in |
| passwords | guessing online | in 15 minutes, 5 failures per account and address, 50 per account and 20 per address, counted before the check; a decoy verification, the same 401 for every refusal |
| passwords | locking a person out | one address takes at most 5 tries at an account; the account's own limit takes 50 |
| passwords | exhausting the host with Argon2 | as many hashes at once as cores; links checked before hashing |
| passwords | a person who knows the old one | a change drops every session of the account; a reset also deletes its API tokens and linked identities |
| invitation and reset links | a copy of the database, or of the logs | only their SHA-256 is stored; neither the secret nor the URL is logged |
| invitation and reset links | interception or replay | 256 bits, after the `#`, used once, valid seven days, a new reset link or a password change voiding the pending ones |
| invitation and reset links | an admin's session stolen, or an admin removed | no link sets the super admin's password; every link dies with its creator's admin role, active account or session epoch |
| the super admin | an account registered with its email ahead of the configuration | that account loses its identities, tokens and reset links as it becomes the super admin |
| API tokens | a copy of the database | only their SHA-256 is stored |
| API tokens | a token leaked | one workspace, its owner's role there, 1 to 90 days, revoked by its owner or with their membership, refused once the account is disabled, spotted by its prefix |
| API tokens | a stolen token escalating | no token creates a token, nor manages any account |
| API tokens | a token leaked, used to open tickets | only one its owner let create tickets, in the repositories its workspace manages, 30 in ten minutes and 60 for the workspace; the issues start no run until a maintainer labels them |
| API tokens | `fournil mcp` led to send its token elsewhere | the address is the person's, over `https://` or the loopback, which no proxy carries; no redirect is followed, and the token is read from a file, never from the command line |
| the forges | a ticket's text that acts on the forge | GitLab quick actions, `Depends-on:` lines and control characters are refused by the web UI, then by the publisher; the dependencies are written by Fournil |
| the forges | another workspace's connection used to open an issue or probe one | the web UI names the caller's workspace in the request, and the publisher uses the connection of the workspace that manages the repository, for the ticket and for each dependency, only when it is that one |
| the forges | `fournil ui` taken over, or its role leaked | it asks the publisher to open issues in every workspace, past the limits on their number and the projects their dependencies must share, with a text the publisher checks; it gets no credential, and no issue starts a run without a maintainer |
| the person's agent | a page or a file that has it open a ticket, or publish what it read | nothing in Fournil, whose answers carry the names the workspace's admins gave its projects: the agent shows the ticket first, as the guide asks, and a maintainer reads the issue before labelling it ([Limitations](/security/limitations/)) |
| linked identities | a provider account claiming someone's email | sign-up only on a verified email the allowlist names, never onto an existing account |
| linked identities | linking the attacker's identity to a victim's account | linking takes the victim's session and the UI's own page, and the `state` of the login cookie |
| linked identities | one identity on two accounts | unique per provider and subject |
| session cookies | forgery or tampering | HMAC-SHA256 under a key derived for cookies only |
| session cookies | theft | `HttpOnly`, `Secure` and `__Host-` over https, eight hours, logout revocation, the epoch |
| passwords | a guesser spreading logins over the UI's replicas, or restarting the count with one of them | the failures counted in the database, each login let through by one transaction that locks its counts |
| session cookies | a copy of a cookie replayed on a replica other than the one logged out of | the logout revocation read from the database with the account, on every request |
| session cookies | another site acting as the person | `SameSite=Lax`, the origin check on every change, a CSP with no inline script |
| workspace content | a stranger guessing slugs | 404 alike for a missing workspace and one the caller is not a member of, before any redirect |
| workspace content | a removed member's session or API token | the membership read on every request and before every batch of an open update stream; their tokens for the workspace deleted |
| workspace content | an admin raising themselves or a friend | admins manage members and viewers only; owners alone grant admin or owner |
| workspace content | an old link leading to another workspace | a slug stays its workspace's for good, and taken by none once it is deleted |
| workspace slugs | an account listing them through `slug-taken` | slugs are not secret: one grants nothing without a membership |
| workspace content | an account attaching repositories it should not read | a workspace attaches only what its own connection reaches, and manages only what the connection's account administers on the forge, both checked in the transaction that attaches |
| Fournil's host | a repository made to write outside the publisher's clone | each clone has a directory no other nests in, git writes symbolic links as plain files and runs no program a repository names |
| forge credentials | a forge that redirects git elsewhere | git gives the credential to the connection's own host alone, and follows HTTPS only |
| other workspaces' tickets | a workspace that slows Fournil down | a time limit on each connection in a pass, on the contexts a tick reads and on each run's start, turns between workspaces, two starts at once for each, a glob matched in a time that grows with the lengths of the glob and of the path alone, 200 repositories per workspace, and [quotas](/operate/accounts/#quotas) on runs at once and on how long each lasts |
| the host the runs go to | an account creating workspaces to run more | one quota for all the workspaces an account created, counted from the rows of the runs, which a workspace deleted leaves; several accounts have several ([Limitations](/security/limitations/)) |
| quotas | an account raising its own | an instance admin's session and the UI's own page, never an API token; each change logged with who made it |
| workspace content | a workspace learning what another one manages | a repository shows as managed by another workspace, never which, and only to a connection that reaches it |
| forge credentials | a workspace acting on a repository through another's connection | each call goes to the connection of the workspace that manages the repository, or, for a run's mirror, to that of the workspace the run is charged to |
| workspace content | a workspace reading a repository another one holds | every read goes through the workspace's stays, and a run or a message through the workspace it was charged to: tickets, runs, messages, projects and events of a repository it never held stay out |
| workspace content | an agent of another workspace's run | the Kubernetes runner: a pod of its own per run, with no Secret but its own; the Docker runner: a container of its own per run, mounting nothing of the host, on a network that keeps it from the others; the local runner gives none, its agents reading what Fournil's account reads ([Limitations](/security/limitations/)) |
| workspace content | a copy of the database | the titles, states, labels, dependencies, profiles and pull request links of its tickets, and the login of who set them `ready`, are there in the clear; so are, for the scheduler's and the puller's roles, the bodies of the issues Fournil tracks, the answers of the maintainers to the tickets that wait for one and the changes they requested on their pull requests, as the last pass read them, and, for the scheduler's and the publisher's roles, the diff of a pull request going to its review and the verdicts being posted, while their commands are in the [publisher's queue](/architecture/components/#the-publishers-queue), and for the scheduler's role, the title of the ticket of each run going, and why one did not start, which may quote git's own message; the pass that follows the workspace's deletion or the repository's detachment erases what the last ones read of it, unless another workspace manages the repository by then |
| workspace content | a copy of the database, or of its backups, through the artifact store | the transcripts and the bundles of every run are there in the clear until the workspace is deleted: the ticket's text, the code the agent read and wrote, what its commands printed, a secret among them included; protect the backups as the repositories themselves, and connect with `sslmode=verify-full` |
| workspace content | a copy of the database, through the event log | what its tickets went through is there in the clear and stays after the workspace's deletion ([Limitations](/security/limitations/)): the titles, the agents' questions and messages, who replied, why a ticket was handed to a person, which may quote the end of what the engine printed, the costs, the names of its workspaces, profiles and budgets, and its forge connections with their URL and account; no event has a field for a credential |
| event log | a component's role rewriting or erasing the history | no component's role may update or delete a row, nor choose an event's place; the scheduler's, the publisher's and the puller's alone append, events of any type; the scheduler's can move the notifier's cursor, so skip its alerts |
| forge credentials | a compromised `fournil ui` | it seals those it is given and holds no key that opens one: what the forges say reaches it through the database, which its role only reads; served by `fournil standalone`, it runs beside them ([Limitations](/security/limitations/)) |
| workspace content | a former or a later holder of a repository | the log read inside the workspace's stays alone, and what the forges said only of what it holds now, and only since it holds it |
| what agents wrote | a viewer | withheld by the API, not only hidden by the UI |
| member invitations | a copy of the database, or of the logs | only their SHA-256 is stored |
| member invitations | a workspace admin letting in someone the allowlist refuses | a member invitation creates no account |
| member invitations | an admin demoted or removed | a link works only while its creator still grants its role |
| member invitations | a look-alike workspace joining a person who opens its link | the page shows the workspace's name and the role, and joins only on a click |
| member invitations | the secret left in the browser or a URL during a provider login | it goes in the login form's body and, as its SHA-256, in the sealed login cookie of that login alone, never in storage, a URL or a log |
| provider logins | another site starting a login, to sign a browser in to an account it controls | a login starts only from a form the UI's own pages post, checked by its `Origin` |
| model credentials | a copy of the database | HPKE to a public key whose private key lives in a file of the operator's, never in the database |
| model credentials | a compromised web UI | its code is given only the public key, which seals and opens nothing: it reads no stored credential, only those typed into it while it is compromised, and can replace one, as an admin can; a flaw that runs code in its process reaches more, since `fournil standalone` serves it beside the private key ([Limitations](/security/limitations/)) |
| model credentials | a sealed row copied to another provider or workspace | the associated data names the workspace and the provider: it does not open there |
| model credentials | an admin, or a stolen admin session, moving an endpoint's base URL to send its stored key elsewhere | a new base URL takes the key again, refused before any request without it; the associated data names the base URL, so the stored key does not open for another |
| model credentials | an admin, or a stolen admin session, reading one back | no answer, log or error carries it; a change only replaces it |
| Anthropic keys and Claude tokens | anyone owning a workspace trying keys in bulk from the server's address | 10 checks per account and 20 per workspace in 10 minutes |
| model credentials | a workspace admin aiming an endpoint at an internal service | https to a host and port the operator lists, no user in the URL, no redirect followed, checked before any request |
| GitHub App connections | a link carrying another app's manifest code, to connect a workspace to an app someone else controls | the code goes to the API only when GitHub returns the state the same tab sent, 32 random bytes kept in its session storage; the code works once |
| GitHub App connections | a workspace admin spending the anonymous GitHub calls of the server's address on bogus manifest codes | 5 conversions in 10 minutes for the whole instance, a code checked as alphanumeric before any request |
| GitHub App connections | the app's private key or its client and webhook secrets | the key is sealed as a token is; the secrets GitHub returns beside it are never kept |
| forge credentials | an unusable connection whose repositories go to an account that should not hold them | only another connection of the same workspace on the same forge takes over, and only for what that forge listed it as reaching within the hour, as administrator for a managed repository |
| forge connection tokens | a copy of the database | sealed to the same public key as model credentials |
| forge connection tokens | a sealed row copied to another connection, workspace or provider, or its kind or URL changed to send it to another forge | the associated data names the purpose, the workspace, the connection, its kind and its forge URL: it does not open there |
| forge connection tokens | an admin, or a stolen admin session, reading one back | no answer, log, error or event carries it; a change only replaces it |
| forge connection tokens | a workspace admin aiming a GitLab connection at an internal service | https to a host and port `allowed_hosts` lists, no user in the URL, no redirect followed, checked before any request and again at each hourly check |
| forge connection tokens | anyone owning a workspace trying tokens in bulk from the server's address | the model providers' limiter: 10 checks per account and 20 per workspace in 10 minutes |
| webhook URLs | a copy of the database, or a sealed row copied to another webhook or workspace | sealed to the same public key as model credentials; the associated data names the purpose, the workspace, the webhook and its chat: it does not open elsewhere |
| webhook URLs | an admin, or a stolen admin session, reading one back | no answer, log, error or event carries it; a change only replaces it |
| the host or the cluster | a workspace admin naming a tools image | a registry `allowed_hosts` names and a digest, checked when it is saved and again at each run; the image runs as confined as the operator's, whatever user, entrypoint or health check it declares, without the run's tokens; on Kubernetes, a volume it declares may escape the bound on the run's disk ([Limitations](/security/limitations/)) |
| Fournil's network | a workspace admin aiming a webhook at an internal service | https to the hosts of the chat it names, or to a host and port `webhook_hosts` lists, apart from `allowed_hosts`, no user in the URL, no redirect followed, checked before the first message and again before each one; the answer never shows, only a reason Fournil words |
| Fournil's network | anyone owning a workspace making Fournil post in bulk | the model providers' limiter for the first messages, 10 webhooks per workspace |
| notifications of every workspace | a workspace admin pointing webhooks at a host that answers slowly | a queue per workspace, of 50 messages, past which its own are dropped; 10 seconds per post |
| people in a chat | an agent's text made to look like a link of Fournil's | escaped for Slack and Discord, sent to Teams as text it does not format |
| workspace content | an event told to the chat of another workspace | an event goes to the workspace it names, or to the one that managed the ticket's repository when it happened, never to every webhook |
| ticks of every workspace | a workspace admin pointing many connections at an allowed host that answers slowly | the checks run beside the ticks, together, each left behind after 15 seconds, 20 at most at once, and an answer over 64 KiB is dropped |
| model credentials key | a copy of the database without the private key | the credentials stay sealed |
| model credentials | `fournil puller` or `fournil publisher` taken over | the process holds the private key, and its database role reads no model provider: the key opens them only with a copy of the database or the password of another role ([Limitations](/security/limitations/)) |
| model credentials key | the private key leaked | it opens every credential of a database copy: a [rotation](/operate/deploy/#rotating-the-credentials-key-pair) and a new credential for every provider are the remedy |
| model credentials | an agent of any workspace under the local runner | none: it reads the private key and the database credentials as Fournil's account does, so every stored credential of the instance ([Limitations](/security/limitations/)); the Kubernetes and Docker runners give a run neither |
| model credentials | a run of another workspace, under the Kubernetes or Docker runner | no run gets a credential: each gets a gateway token of its own, in a pod and a Secret of its own or a container of its own, which reaches its own model within its own budget, if it has one; under the local runner, a run reads the environment of every other run going on |
| model credentials | the logs, events, errors and files Fournil writes | the credential reaches the model gateway in the run's lease alone, sealed to the gateway's key, and the lease holds the SHA-256 of the run's token, never the token; the run's token lives in the engine process's environment alone, out of the reach of the agent's commands under the Kubernetes and Docker runners, reaches a run pod only through the run's own Secret, and a run container only through its own configuration, each deleted with the run, and the `models.json` of a run names its variable, not its value |
| model credentials | the run's own agent, or a prompt injected into it | under the Kubernetes or Docker runner, the credential never reaches the run: its gateway token does, which the agent can leak, and which spends about one call's reservation beyond the run's budget, or without a limit when the run has none, and nothing once the run is closed, or 30 seconds after its runner died; under the Kubernetes runner it works from run pods alone |
| the run's tokens | code of the repository: its tests, the packages they install, its `mise.toml` | under the Kubernetes and Docker runners, it runs in a container without the tokens, which sees neither pi's processes nor its files, and the files pi takes a command from are read-only to its agent; under the local runner it runs as pi's user and reads them |
| model credentials | a pod other than a run pod | the gateway's port admits run pods alone, and every call carries a run's token |
| model credentials | a copy of the database with leases in it | each credential is sealed to the gateway's key, and each token is there by its SHA-256 alone |
| git, gateway and broker tokens of a run | a copy of the database, its backups or its write-ahead log, with a run asked for in it | what the run starts from is sealed whole to the runner's key, which `fournil standalone` draws at start-up and never writes down, so that once it stops no one opens it, and which `fournil runner` reads from a file of the operator's |
| git, gateway and broker tokens of a run | the runners' private key leaked | with a copy of the database, it opens the runs no runner had claimed yet, their git tokens included, which reach [more than the run](/security/limitations/); [replace the key pair](/operate/deploy/#rotating-the-runners-key-pair), and the tokens of the forge connections in use |
| forge credentials, tickets | `fournil runner` taken over | it holds the engine's socket or the right to start pods in the runs' namespace, the tokens of the runs it follows and the key that opens those asked for; no model credential, and none of the stored ones it does not already use: it is given no key of theirs, and its role reads none. With the engine's socket, though, it reads the secrets of every container of that engine, those of all the services in the Docker Compose mode, and it is root on the host when the engine is rootful. The git tokens reach what their connection does, and what it says of a run is believed, a reviewer's verdict included. Only the forge's own rules, its protected branches and required checks, stand between it and a merge: the sensitive paths hold back what Fournil merges, not what a git token does ([Limitations](/security/limitations/)) |
| runs | a runner cut off from the database, then back | it stops its runs after 15 seconds without an answer, their sessions are resumed elsewhere after 30, and the rows of `runs` it no longer holds take nothing from it |
| git, gateway and broker tokens of a run | someone who writes to the database changing a run asked for, so that its token goes to a server of theirs | the URLs are sealed with the tokens, and the associated data names the run, its workspace and its ticket: changed, or moved to another row, it does not open, and the run does not start |
| model credentials | someone who writes to the database pointing a lease at a server of theirs | the credential's associated data names the run, its token, the provider's kind and its base URL: changed, it does not open, and nothing is sent |
| model credentials | the gateway's key or its pod taken over | it opens the credentials of the runs in flight, not the workspaces' stored ones, whose key is another, which the gateway is not given; beside the leases, its database role sees only the ids of the runs in flight and when each was last shown |
| budgets | a run's agent reporting less than it used, or nothing | under the Kubernetes or Docker runner, the gateway counts from the provider's answers, never from the run's output, reserves each call's output before forwarding it, meters a call to its end whatever its client does, charges a call that failed at the provider all it reserved, and forwards only the fields, betas and tools pi uses, which the provider bills as tokens; under the local runner, the agent can rewrite what Fournil records, as it reads and writes what Fournil's account does ([Limitations](/security/limitations/)) |
| repositories | a run reading the repositories of another workspace | a run's mirrors are repositories its own workspace attached, fetched with that workspace's credential into copies no other workspace shares; under the Kubernetes or Docker runner its pod or container gets nothing else, while under the local runner the agent can read the runner's other mirrors on disk |
| repositories | a run reading a repository of a project its ticket is not in | the scheduler names the mirrors of the ticket's projects alone, and grants the broker's channels of these; owners and admins alone choose the projects, and a repository leaves one only while no run is in progress on it; no session that read a repository or messages out of reach since is resumed; under the local runner, a run can read the other mirrors on disk ([Limitations](/security/limitations/)) |
| repositories | two repositories whose names differ by an extension | each has a mirror of its own, named after its whole path, and a run's copy holds only what that mirror's branches and tags reach |
| broker messages | a run of another workspace | a grant names the workspace the run is charged to, and the projects of its ticket's repository, and a message reaches only the runs of the workspace that posted it whose ticket shares a project with it; under the local runner, a run can read another run's token from its environment |
| conversations and budgets | a ticket whose repository moves to another workspace | its next run starts a session of its own: neither the scheduler nor the runner resumes a session a run of another workspace held, and the new workspace counts only its own runs' attempts and spending |
| broker tokens | a copy of the database | each token is there by its SHA-256 alone, and sealed to the runner's key until the run starts |
| broker messages | `fournil broker` taken over, or its role's password leaked | the role reaches no table, only views of the runs in flight and the messages of their projects; it can log nothing but a message or a reading in the name of one of these runs, its own ticket and projects ([Limitations](/security/limitations/)) |
| broker | a run flooding it, or anyone who reaches its port with no valid token | at most 64 connections from one address, the loopback aside, and 30 seconds for a request; at most four calls of a run at once, on a pool of database connections of the broker's own, part of which token lookups never take; a read whose cost does not grow with the history; each statement ends after 8 seconds, and a run posts 10 messages at most |
| workspace content | a run started while its repository changes workspace | a run, its end and its broker messages show to the workspace they were charged to alone; the stays decide only for events that name no workspace |
| budgets | a run whose budget is lost or unreadable on its way to the gateway | the budget is a column of the lease that takes an amount or nothing, neither infinite nor `NaN`, and the gateway's role cannot write it |
| budgets | a run making calls at once through several replicas, or several runs sharing a day | each call reserves in the lease's row, and in the day's, in one transaction whose statements check what is left: they pass each limit by one call's reservation together |
| budgets | a replica killed in the middle of a call | another replica charges the run all the call reserved, within 35 seconds |
| budgets | an outsider labelling an issue with a costly profile, or an unlimited one | a profile label counts only when someone with triage access or more applied it last |
| agents | an outsider directing one, by answering its questions on the issue they opened or requesting changes on its pull request | neither starts a run or reaches an agent below triage access; the request only keeps auto-merge off |
| agents | an outsider who edits their issue once a maintainer set it `ready` | the run is stopped and the ticket waits in `needs-human` for a maintainer to set `ready` again; no run starts on the new text |
| tickets' order | an outsider whose issue gets a priority label from a template or a triage bot | it starts nothing without a maintainer's `ready`; it can then go before the other tickets of its workspace, never of another, until someone removes the label |
| a deleted workspace's data | another workspace attaching the repository | the purge erases the deleted workspace's runs, and keeps what the other makes |
| database | a component's role password leaked, or the component taken over | the role reaches its component's tables alone, never the schema; of Fournil's commands, only `fournil migrate` holds the owner's password: in the Docker Compose and Kubernetes modes, each component mounts its own secrets alone |
| database | in the Docker Compose mode, a component taken over listening in PostgreSQL's place, to be sent the others' passwords | every component mounts the directory of PostgreSQL's socket read-only |
| Fournil's network, the cloud's credentials | in the Kubernetes mode, the model gateway, the broker or the web UI taken over | NetworkPolicies: the broker calls DNS and port 5432 of any address, the model gateway port 443 too, the web UI any address, and none a cloud's metadata endpoint; none holds a service account token; in the Docker Compose mode, nothing limits what they call ([Limitations](/security/limitations/)) |
| auto-merge | the publisher's role leaked, or `fournil publisher` taken over | it can file no command and start no run, but it answers those filed: a report that hides a sensitive path, gives the reviewer another diff, or says that auto-merge is off when it is on, is believed; the reviewer still loads the base branch the scheduler read ([Limitations](/security/limitations/)) |
| tickets | the puller's role leaked, or `fournil puller` taken over | it can file no run and no command, and its role reads the sealed forge credentials and no model credential; what it says of a ticket is believed, who readied it included, so it can have an issue nobody approved worked on, within the workspace's budgets; taken over, the process also holds the private key, and so acts on the forges as every workspace's connections ([Limitations](/security/limitations/)) |
| tickets | a puller cut off from the database, then back with an old pass | it lost its workspaces after 30 seconds, and the transaction that keeps a pass checks so |
| database | a role's password in the server's logs, or in Fournil's | `fournil migrate` sends a SCRAM-SHA-256 verifier it computes itself, never the password, and logs none of the statements it runs |
| database | a component started on a schema its build does not know | it checks the schema's version first and refuses to start |
| database | a role of another instance on the same server given this database's tables | a role `fournil migrate` creates names its database in its comment, and a role naming another is refused |
| database | a component's role shared through another role: a group whose members inherit it, or a member of a role that can do more | `fournil migrate` refuses a role that belongs to a role, or that has a member other than the owner who created it |
| database | a role, or a password, of another application on the same server named as a component's | `fournil migrate` sets the password of none but the roles it created for this database, and refuses a role that can do more than log in: owning an object, creating in the database or in its schema, or an attribute beyond `LOGIN` |

What it does not stop: a run's agent reads its gateway token, and another run that gets it
spends the first one's budget while it lasts, or without a limit when it has none; a
person who holds an admin's session invites anyone while it lasts; a
stolen cookie works until it expires, the account's epoch changes, or the person logs out, and what it created in the meantime, an API token or a linked identity, stays until
its owner removes it or an admin resets the account.
