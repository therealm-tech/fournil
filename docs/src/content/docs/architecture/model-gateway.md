---
title: Model gateway
description: "How runs reach their model through a gateway that holds the credential and counts what they use."
sidebar:
  order: 5
---

The model gateway, [gateway](https://github.com/therealm-tech/fournil/tree/main/gateway), stands
between the runs and the model providers. It opens each workspace's credential for the runs in
flight, takes a token of the run's own in its place, and counts what each run uses from the
provider's answers, never from what the run prints. Once a run's budget is spent, it refuses the
run's next call. What it knows of a run is a lease in PostgreSQL, so any of its replicas serves
any call.

```mermaid
sequenceDiagram
  participant fournil as scheduler, runner
  participant db as PostgreSQL
  participant pi as engine: pi
  participant gateway as model gateway, any replica
  participant provider as model provider
  fournil->>db: open the lease: token's digest, model, budget, sealed credential
  fournil->>pi: start, the run token as its key
  pi->>gateway: provider API call, run token
  gateway->>db: find the lease of a run still followed, count the call
  gateway->>db: reserve the call's most
  gateway->>provider: the same call, the workspace's credential
  provider-->>gateway: answer, with its usage
  gateway-->>pi: answer
  gateway->>db: charge the usage to the run, as it goes
  db-->>fournil: NOTIFY: the usage changed
  fournil->>db: close the lease, then delete it
```

## A run's lease

The scheduler opens a run's lease just before it asks for the run: a row of `gateway_leases` with
the SHA-256 of the run's token, its model and the model's prices, its budget if it has one, and
the provider's credential. It opens that credential with the private key of
[`model_providers`](/reference/configuration/#model_providers), and seals it at once to the
gateway's own public key, with HPKE as in the providers' table. The run, its token's digest, the
provider's kind and its base URL are the associated data, so a credential copied to another
lease, or left on one whose base URL changed, does not open. The runner gets the run's base URL
and token, never the credential.

The lease is deleted once the run is closed and what it used is in its manifest, the sealed
credential with it: the database holds the credentials of the runs in flight for the gateway, and
no other. Before each pass over the tickets, the scheduler does the same for every run that is not
going, which a Fournil that died left, a run that did not start, or a close that failed: it closes
the lease, records in the run's manifest what it used, then deletes it. The ticket of a run
whose usage it cannot record waits for a later pass, and every ticket waits while it cannot read the
leases or the run's manifest. No crash between two of those steps loses what a run spent.

A run can also end during a pass, too late for its lease to be settled at the start of it, and its
manifest then holds only what the runner last read if the database was away. So a ticket one of
whose runs ended or was stopped since the pass began waits for the next pass, which settles that
lease first, and no run starts while another of its ticket goes on: the ticket's next run gets what
is left of its amount once everything the last one spent is counted. Waiting costs one pass, or as
many as the lease takes to settle. Reserving against the lease instead would count a run's spend in a second
place, beside its manifest, and could only guess at the calls whose end is not written yet.

## A lease lets calls in while its run is followed

A lease has no end of its own: it lets calls in while a runner follows its run. The runner that
claimed a run [shows every 5 seconds](/architecture/components/#the-runs-asked-for) that it still
does, on the database's clock, and the statement that lets a call in, like the one that reserves for
it, takes a run only when it was shown in the last 30 seconds. So the token of a run works neither
before a runner claims it, nor once the run ended, nor past 30 seconds after its runner died, on every
replica at once and with nobody left to close the lease. A run its runner still follows keeps its
token however long it lasts, whatever happens to the gateway or the scheduler: a runner that cannot
show a run stops it after 15 seconds, before the gateway refuses its calls. Only a
[jump of the database's clock](/security/limitations/) can have it refused meanwhile.

A lease that lets nothing in stays, with what its run used. The calls let in before go on to their
end and are billed, and the scheduler records it all in the run's manifest at its next pass, when
Fournil starts again if it had stopped.

## The run token

The token holds 256 bits from a generator the operating system seeds, and is prefixed so that pi
speaks as a subscription when the provider is a Claude subscription. The run
gets that token in place of the credential, in the environment of its engine process alone: as
`ANTHROPIC_API_KEY` for an Anthropic API key, as `ANTHROPIC_OAUTH_TOKEN` for a subscription, as
`FOURNIL_MODEL_API_KEY` for an endpoint. pi sends the gateway what it would send the provider,
under the provider's own paths: `/models/anthropic/v1/messages` for the Anthropic kinds,
`/models/openai/chat/completions` for an endpoint.

The token reaches the run's model alone, through the gateway alone, until the run ends, spends
its budget or [is no longer followed](#a-lease-lets-calls-in-while-its-run-is-followed). The agent can still read it, like anything in its environment, and leak it: another
run that gets it spends the first one's budget while it lasts, or without a limit when it has none.

## Checking a call

The gateway checks the token before it reads a body, and refuses with a 401 a token that is
unknown, closed or of a run nobody follows, and a run whose budget is spent with a 403, which pi does not retry. A body holds 32 MiB at
most and arrives within 30 seconds, and the bodies of all runs being read and checked hold 128
MiB at most together, past which a body waits for room: a run cannot exhaust the gateway's
memory, which every run it serves depends on. Those 128 MiB are each replica's own, as its memory
is. The body is read without building its tree:
its top-level fields are kept as they came, and its tools are read one at a time.

The gateway forwards only what pi sends, all of which the provider bills as the tokens the
gateway counts: the top-level fields pi writes for each API, the Anthropic betas pi asks for, in
the body or the `anthropic-beta` header, bar the server-side fallback, which answers with
another model, and the headers that say how to read the request and describe its client. It
refuses anything else, such as Anthropic's compaction, server tools and priority tiers, or
`OpenAI`'s several choices and audio, and any tool the provider runs itself, whether in the
request's list or added on the way by a system message: a run's tools run on its side. It
refuses a model other than the run's, a body that is not a JSON object, that names `model` or
`stream` in another case, a `stream` that is not a boolean, and a token limit that is not a whole
number or is past 1,048,576 tokens. It forwards the body as it read it, so that a duplicate key reads the same at the
provider, writes `max_completion_tokens` into an `OpenAI` request that sets no limit, and asks an
`OpenAI` stream for its usage.

## Swapping the token for the key

Each call reserves what it may use: its request read as input, a token for three bytes, and the
output its limit allows. It is let in only while what the run used and what its calls under way
reserved leave its budget unspent: a run that its other calls hold back gets a 429, which pi
retries, as it does past 8 calls under way. A run thus spends one call's reservation past its
budget, plus what the input estimate misses.

One `UPDATE` of the lease checks and reserves, its `WHERE` holding the rule, so that two calls
reaching two replicas at once are let in one after the other, the second against what the first
reserved. The 8 calls are counted in the same row, the same way.

A run whose budget has an amount per day also reserves in a row of `gateway_days`, which every run
counted in that budget on that day shares, whatever its profile. The two reservations are one
transaction: neither holds without the other. The runs sharing a day thus pass it together by one
call's reservation, as a run does its own budget.

A run without a budget reserves and counts the same way, its calls under way capped at 8 too, and
is never refused for what it spent.

The gateway then opens the lease's credential, swaps the token for it, as an `x-api-key` or a bearer, and
makes the call in a task of its own, following no redirect, which streams the answer back and
reads it to its end whether the run still listens or not: a run that hangs up, or stops reading
for 10 seconds, is charged all the same.

## Counting the usage

It reads the usage from the answer of every call that succeeded: Anthropic's `message_start`
and `message_delta`, `OpenAI`'s usage chunk, or the body of an answer that does not stream. It
prices it with the model's rates, the tier the request's input reaches, cache reads and writes,
and a one-hour cache write at twice the input rate, and charges it to the lease as it goes, so that
the runner sees the budget spent mid-answer: each charge notifies the runner's `LISTEN`, which
also reads the usage every 5 seconds, should a notification be lost. A charge carries the call's
total, so one tried again bills nothing twice. A successful answer whose usage gives no output
count, or is `null`, is counted from its size and the request's and logged. A call that fails
once the provider has it, whether the connection drops, the answer breaks off or it outlasts the
gateway's 10-minute wait, is charged all it reserved: the provider may have answered it in full.

Closing a run marks its lease closed: every replica refuses its token from then on, and the calls
let in reserve nothing more. The close waits up to a minute for the calls under way, whose answers
hold their usage, then charges the run what the others reserved and were not charged yet, which
their replicas drop at their next renewal. A run's cost is what its lease counted when the runner
closed it.

## Several replicas

A call under way is a row of `gateway_calls`, with what it reserved and the replica that serves
it. Every 5 seconds, a replica renews its calls for 30 more, and ends those whose time is over,
whichever replica had them: a replica that died leaves calls nobody renews, and another charges
their runs what they reserved, since the provider may have answered them in full. A replica that
was only cut off from the database for that long finds its calls ended when it comes back, and
drops them.

A replica that cannot reach the database lets no call in, and answers with a 503, which pi
retries. A call that ends while the database is away tries to write its end for a few seconds,
then leaves it to that same rule. A replica told to stop takes no new call, ends those under
way for up to a minute, then leaves the rest to the others.

An agent can call the gateway as often as it likes, so what it can hold is bounded before the
database is asked anything: 8 calls of one token through a replica, which take turns on one
connection, and 4 tokens it has not served looked up at once. The renewals and the end of the expired calls each have
a connection of their own, and a query that takes too long is given up.

## Where it runs

```mermaid
flowchart TB
  subgraph host["standalone: Fournil's host"]
    run["fournil standalone<br/>with a gateway inside"]
    local["local runs"]
  end
  subgraph apart["Docker Compose: a host; Kubernetes: a cluster"]
    containers["run containers"]
    pods["run pods"]
    gw["fournil gateway<br/>one replica, or several in Kubernetes"]
  end
  local -->|"loopback, a free port"| run
  containers -->|"the host's address on the runs' network, by the firewall"| gw
  pods -->|"the gateway's port, by NetworkPolicy"| gw
  run -->|"leases"| db[("PostgreSQL")]
  gw -->|"leases"| db
  run -->|"the workspace's credential"| provider["model providers"]
  gw -->|"the workspace's credential"| provider
```

Local runs reach a gateway inside `fournil standalone`, on a free port of the loopback. Run
containers reach [`fournil gateway`](/reference/command-line/#fournil-gateway) at the address of the Docker
host on their network, whose port their firewall lets them reach, when
[`runner.docker.gateway`](/reference/configuration/#runnerdocker) names its public key, as it does in the
Docker Compose mode and for every [`fournil runner`](/architecture/components/#the-runners); with a
`listen` there instead, `fournil standalone` serves them itself. Run pods reach [`fournil gateway`](/reference/command-line/#fournil-gateway), a
process of its own in the cluster, behind a Service: as many replicas as the operator runs, whose
pods hold the gateway's private key and its database role's password, no forge credential and not
the private key of the workspaces' credentials. A NetworkPolicy admits the run pods alone on its
port.

The gateway inside `fournil standalone` draws its key pair at start-up and keeps it in memory: the
runs it serves end with that process. `fournil gateway` reads its private key from a file, the
same in every replica, and the scheduler seals to the public key that
[`runner.kubernetes.gateway`](/reference/configuration/#runnerkubernetes) or
[`runner.docker.gateway`](/reference/configuration/#runnerdocker) names. A run in flight
whose lease is sealed to another key loses its model: change the pair while no run is going.

Both connect to the database as the [gateway's role](/architecture/components/#database-roles),
which reads the leases and which runs are followed, writes the leases' counts, and can neither open one nor change a budget, a
token or where a credential goes.

Setting it up is in the [Docker Compose](/modes/docker-compose/) and [Kubernetes](/modes/kubernetes/)
modes; why the gateway exists, why its leases are in the database, and why it is a process of its own is in
[Design decisions](/architecture/design-decisions/#what-a-run-used-is-counted-on-the-way-to-its-model-not-from-what-it-says).
