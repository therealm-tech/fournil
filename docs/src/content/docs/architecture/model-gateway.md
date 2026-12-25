---
title: Model gateway
description: "How runs reach their model through a gateway that holds the credential and counts what they use."
sidebar:
  order: 5
---

The model gateway, [gateway](https://github.com/therealm-tech/fournil/tree/main/gateway), stands
between the runs and the model providers. It holds each workspace's credential for the runs it
lets in, gives each run a token of its own in its place, and counts what each run uses from the
provider's answers, never from what the run prints. Once a run's budget is spent, it refuses the
run's next call.

```mermaid
sequenceDiagram
  participant runner as runner
  participant gateway as model gateway
  participant pi as engine: pi
  participant provider as model provider
  runner->>gateway: open the run: model, credential, budget
  gateway-->>runner: base URL, run token
  runner->>pi: start, the run token as its key
  pi->>gateway: provider API call, run token
  gateway->>gateway: check the token, reserve the call's most
  gateway->>provider: the same call, the workspace's credential
  provider-->>gateway: answer, with its usage
  gateway-->>pi: answer
  gateway->>gateway: charge the usage to the run
  runner->>gateway: usage so far?
  gateway-->>runner: usage
  runner->>gateway: close the run
  gateway-->>runner: what it used, the token refused from then on
```

## The run token

The runner opens a run at the gateway with its model and its budget, and gets back a base URL
and a token of 256 bits from a generator the operating system seeds, kept by its SHA-256,
prefixed so that pi speaks as a subscription when the provider is a Claude subscription. The run
gets that token in place of the credential, in the environment of its engine process alone: as
`ANTHROPIC_API_KEY` for an Anthropic API key, as `ANTHROPIC_OAUTH_TOKEN` for a subscription, as
`FOURNIL_MODEL_API_KEY` for an endpoint. pi sends the gateway what it would send the provider,
under the provider's own paths: `/models/anthropic/v1/messages` for the Anthropic kinds,
`/models/openai/chat/completions` for an endpoint.

The token reaches the run's model alone, through the gateway alone, until the run ends or spends
its budget. The agent can still read it, like anything in its environment, and leak it: another
run that gets it spends the first one's budget while it lasts, or without a limit when it has none.

## Checking a call

The gateway checks the token before it reads a body, and refuses an unknown or closed token with
a 401 and a run whose budget is spent with a 403, which pi does not retry. A body holds 32 MiB at
most and arrives within 30 seconds, and the bodies of all runs being read and checked hold 128
MiB at most together, past which a body waits for room: a run cannot exhaust the gateway's
memory, which every run of the cluster depends on. The body is read without building its tree:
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
number. It forwards the body as it read it, so that a duplicate key reads the same at the
provider, writes `max_completion_tokens` into an `OpenAI` request that sets no limit, and asks an
`OpenAI` stream for its usage.

## Swapping the token for the key

Each call reserves what it may use: its request read as input, a token for three bytes, and the
output its limit allows. It is let in only while what the run used and what its calls under way
reserved leave its budget unspent: a run that its other calls hold back gets a 429, which pi
retries, as it does past 8 calls under way. A run thus spends one call's reservation past its
budget, plus what the input estimate misses.

A run without a budget reserves and counts the same way, its calls under way capped at 8 too, and
is never refused for what it spent.

The gateway then swaps the token for the workspace's credential, an `x-api-key` or a bearer, and
makes the call in a task of its own, following no redirect, which streams the answer back and
reads it to its end whether the run still listens or not: a run that hangs up, or stops reading
for 10 seconds, is charged all the same.

## Counting the usage

It reads the usage from the answer of every call that succeeded: Anthropic's `message_start`
and `message_delta`, `OpenAI`'s usage chunk, or the body of an answer that does not stream. It
prices it with the model's rates, the tier the request's input reaches, cache reads and writes,
and a one-hour cache write at twice the input rate, and charges it to the run as it goes, so that
the runner sees the budget spent mid-answer. A successful answer whose usage gives no output
count, or is `null`, is counted from its size and the request's and logged. A call that fails
once the provider has it, whether the connection drops, the answer breaks off or it outlasts the
gateway's 10-minute wait, is charged all it reserved: the provider may have answered it in full.

Closing a run refuses its token, and the calls it let in reserve nothing more; it waits up to a
minute for its calls under way, whose answers hold their usage, then stops those still going
and charges the run what they reserved and were not charged yet. A run's cost is what the
gateway counted when the runner closed it.

## Where it runs

```mermaid
flowchart TB
  subgraph host["Fournil's host"]
    run["fournil standalone<br/>with a gateway inside"]
    local["local runs"]
    containers["run containers<br/>Docker runner"]
  end
  subgraph cluster["Kubernetes cluster"]
    pods["run pods"]
    gw["fournil gateway"]
  end
  local -->|"loopback, a free port"| run
  containers -->|"the host's address on the runs' network"| run
  pods -->|"the gateway's port, by NetworkPolicy"| gw
  run -->|"control API, control token"| gw
  run -->|"the workspace's credential"| provider["model providers"]
  gw -->|"the workspace's credential"| provider
```

Runs on Fournil's host reach a gateway inside `fournil standalone`, on a free port of the loopback. Run
containers reach that same gateway at the address of the Docker host on their network,
[`runner.docker.gateway`](/reference/configuration/#runnerdocker), whose port their firewall lets
them reach. Run pods reach [`fournil gateway`](/reference/command-line/#fournil-gateway), a
process of its own in the cluster: a pod that holds no forge credential, no database and no key
file, only the credentials of the runs under way. A NetworkPolicy admits the run pods on its
port and `fournil standalone` alone on its control port.

## The control channel

`fournil standalone` drives `fournil gateway` through a control API on another port, set in
[`runner.kubernetes.gateway`](/reference/configuration/#runnerkubernetes):

| Call | What it does |
| --- | --- |
| `PUT /runs/{run}` | lets a run in, with its model, its credential and its budget, or the word that it has none: a call that says neither is refused |
| `GET /runs/{run}/usage` | answers once the run's usage differs from what the caller knows, or with a 204 after 25 seconds, and a 404 once the run is closed |
| `DELETE /runs/{run}` | closes the run and returns what it used, or a 404 for a run the gateway does not know |

Every control call carries a token of 32 bytes or more, from a file both sides read, compared by
its SHA-256. A run's lease lives in the gateway's memory: `fournil gateway` restarted forgets the
runs it let in, whose calls it then refuses and whose close it answers with a 404, and
`fournil standalone` keeps what it last counted for them.

Setting it up is in [the Kubernetes mode](/modes/kubernetes/); why the gateway
exists and why the run pods' one is a process of its own is in
[Design decisions](/architecture/design-decisions/#what-a-run-used-is-counted-on-the-way-to-its-model-not-from-what-it-says).
