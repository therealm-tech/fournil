# Architecture

How fournil is built and why. What it does and how to run it are in the [README](README.md).

## Overview

fournil is a reconciler. On every tick it reads the issues, milestones and pull requests of the
repositories it manages, on one or more GitHub and GitLab forges, decides the next step of each
ticket, and takes it. The forges are the source of truth for the state of the work. fournil runs
against a PostgreSQL database, which holds the lock that keeps a single `fournil run` active. A
coding agent writes the code in a
sandbox that holds no forge credential; fournil publishes what the agent wrote, has another agent
review it, merges it when the gates pass, and ships a release when a milestone closes.

The operator groups repositories into projects, micro-services sharing a context for instance. A
ticket is one issue of one repository and ends in one pull request there; a change that spans
repositories is several tickets linked by `Depends-on:`. An agent reads every repository of its
project that its workspace holds, and the project's context repositories, through local
read-only mirrors.

```mermaid
flowchart LR
  user["user's own agent"] -->|"MCP, stdio"| mcp["fournil mcp"]
  mcp -->|"create issues"| forge["forges<br/>GitHub / GitLab"]

  subgraph core["fournil run: operator side, holds forge credentials"]
    puller["puller"] -->|"observations"| scheduler["scheduler"]
    scheduler -->|"start, resume, cancel"| runner["runner"]
    publisher["publisher"]
    reviewer["reviewer"]
    notifier["notifier"]
    broker["broker"]
  end

  subgraph sandbox["sandbox: no forge or model credential"]
    engine["engine<br/>pi"]
  end

  gateway["model gateway<br/>fournil gateway, or in fournil run for local runs"]

  forge -->|"poll, conditional requests"| puller
  runner -->|"process, container or pod, workspace at base commit"| engine
  runner -->|"fetch before each run"| mirrors[("mirrors")]
  mirrors -->|"read-only, catalogue"| engine
  engine -->|"MCP over HTTP, run token"| broker
  engine -->|"bundle, manifest, transcript"| artifacts[("artifact store")]
  artifacts -->|"bundle"| publisher
  publisher -->|"push, PR, verdict, merge, release"| forge
  reviewer -->|"review run"| runner
  publisher -->|"release run"| runner
  notifier -->|"outbound webhooks"| chat["Slack / Discord / Teams"]
  core -->|"append"| events[("event log")]
  core -->|"migrations, instance lock"| database[("PostgreSQL")]

  browser["browser or API client"] -->|"HTTPS"| ui["fournil ui"]
  events -->|"index, follow"| ui
  artifacts -->|"transcripts"| ui
  ui -->|"ticket state"| forge
  ui -->|"accounts, workspaces, credentials"| database
  ui -->|"OAuth, OpenID Connect"| providers["login providers"]
  ui -->|"list models, to prove a credential"| models["model providers<br/>Anthropic / OpenAI-compatible"]
  runner -->|"open, usage, close"| gateway
  engine -->|"provider API, run token"| gateway
  gateway -->|"workspace credential"| models
```

## Components

The code is a Cargo workspace: one crate for the domain (events, ticket lifecycle, the ports
below), and one crate per component and per adapter. Components talk to each other only through
events and ports, so any of them can move to its own process without touching the others.

**Forge adapter.** Speaks to one GitHub or GitLab instance behind one port shaped by what fournil
does, not by either API: list ready issues, set a ticket's state, open a change request, read its
CI and review status, merge, list repositories, read a milestone, publish a release. The GitHub
adapter authenticates as a GitHub App; the GitLab adapter as a bot account with a project or group
access token. The operator names each forge; every repository is a forge and a path, and the
binary routes each call to the adapter of its forge.

The GitHub adapter, [forge-github](forge-github/), signs a short-lived JWT with the app's key,
finds the app's installation on each repository owner, and mints an installation token it renews
five minutes before it expires. Every read carries the `ETag` of its last answer, and GitHub does
not count a `304 Not Modified` against the rate limit. GitHub has no scoped labels, so the adapter
keeps a ticket's `fournil::*` label single: it adds the new one before removing the old, since an
issue left with none in between reads as cancelled, and an issue carrying several, such as `ready`
added by a person over `needs-human`, is in the state labelled last according to its timeline.
Bots, fournil's own app included, never count as maintainers. A commit whose branch requires a
check that has not reported yet is pending, not without CI: GitHub registers the workflows of a
push a moment after it. Enabling auto-merge on a pull request with nothing left to wait for
merges it directly, since GitHub refuses auto-merge then.

The GitLab adapter, [forge-gitlab](forge-gitlab/), sends its access token on every request and
refuses an instance not served over HTTPS. Every read carries the `ETag` of its last answer and
reuses that answer on a `304 Not Modified`. Scoped labels exist only on GitLab's paid tiers, so
setting a state removes the other `fournil::*` labels in the same call. A reporter counts as a
triager and a developer as a writer, and who applied `fournil::ready` comes from the issue's label
events. The required check is "Pipelines must succeed". A commit's CI is its latest branch or merge
request pipeline, never a tag's, and a merge request whose head has no pipeline yet is pending as
long as the repository defines a CI. An "is blocked by" link counts as a `Depends-on:` entry.
GitLab issues have no "not planned" close reason: an issue closed as a duplicate or moved to
another project stands for it. Auto-merge is merge when the pipeline succeeds, or the merge train
on a project that has one. A merge request from a fork reusing a `fournil/*` branch name is ignored.

**Puller.** Lists the open issues carrying a `fournil::*` label, their milestones, dependencies,
comments and pull requests, and turns them into observations. It uses conditional requests, so an
unchanged forge costs next to nothing in API quota. It never decides anything. A repository it
cannot read is reported unreachable, and an issue it cannot read unreadable: the scheduler leaves
their tickets as they are rather than taking them for untracked. A forge that rate-limits it is
skipped until the next tick.

**Scheduler.** Owns the ticket lifecycle below. From the observations it computes the next
transition of each ticket and performs it, within the concurrency limit of each repository.
Exactly one scheduler is active at a time: the one whose `fournil run` holds the instance
lock, below. It keeps no state of its own: each tick, a ticket's
state is its label, its runs are the manifests in the artifact store since the ticket was last
set `ready`, and the runs alive are the runner's. It drives the publisher, the reviewer and the
release circuit through ports of its own, and records what it does in the event log, which the
notifier reads from. A run's end and cost go there too: the scheduler reports them from the
run's manifest once the runner no longer lists the run, for every run of each ticket it
advances and for a run it cancels; the release circuit reports those of release runs.

**Runner.** Where an agent runs: it prepares a workspace at the ticket's base commit, starts the
engine in it, and reports the runs still alive (`list_active`) so a restarted scheduler reattaches
to them instead of starting them again. When the engine ends, the runner writes the run's manifest
to the artifact store, with the bundle of the commits on top of the base commit after a `done`:
the scheduler reads a run's result there. The manifest is written before `start` returns and
names the run's session as soon as the engine reports it; a run stays in `list_active` until its
final manifest is written. Only the author works on a branch, `fournil/<issue>`; the spec check
and the reviewer get their commit detached. A run that resumes a session starts from the files of
that session alone, which the engine names (`Engine::holds_session`), copied from the engine
state of the run that held it: the transcript, and nothing the engine loads as configuration or
code, which that run's agent could have written there for every later run of the ticket to load.
A session the run kept no file of cannot be resumed, nor one a run charged to another workspace
held. Before it starts the engine, the runner
writes the files the engine asks for into the run's engine state, and opens the run at the
model gateway with its model and budget, which gives the run a token of its own. While the run
goes on, it follows what the gateway counts the run used, saves it in the manifest, and stops the
run once it spends the budget, since the engine does not stop by itself. Once the engine ends,
it closes the run at the gateway, which refuses its token from then on, and records what the
gateway counted, whatever the run printed; a run that crashed once the gateway refused it a call
on its spent budget ends as having spent it. A close that fails for a while is tried twice
again; when the gateway still cannot close it, the run keeps what it last counted, and its token
stays good until the gateway restarts.

The local process runner runs the engine as a child process in a process group of its own, with
an emptied environment: `PATH`, the locale, for the author and the releaser what `mise` sets for
the repository's tools and where mise keeps them, the variables the operator passes through, and
the engine's own, the run's gateway token and broker token among them. Its `HOME` is a
directory of the run's own, so nothing in the home of fournil's account, its git configuration,
SSH keys or CLI logins, is in reach of the agent. What a run starts with is the
operator's: the home starts as a copy of a template directory, empty without one, and the
variables the operator sets go over all the others, so an operator shapes the agents' machine
without a change to fournil. Stopping a run stops the whole
group, and so whatever the agent started. When fournil stops, it stops its children and leaves
their manifests without an end: the next scheduler resumes their sessions. It keeps a bare cache
of every repository it fetches; each run gets its own copy, from which the workspace is cloned,
and its directory is removed once the manifest is written. The fetch reads the operator's
credential from its own environment, through a credential helper given on its command line, so
the token is written to no git configuration and no command line. Git runs without the
configuration of fournil's account, which keeps its credential helpers, signing keys and hooks
away from the agent, and commits under the runner's own identity: through `GIT_CONFIG_GLOBAL`
for fournil's own git commands, through the run's home for the agent's.

The Kubernetes runner, [runner-kubernetes](runner-kubernetes/), lays each run out the same way,
then starts it in a pod of its own, in a namespace that holds nothing but run pods. The pod's
first process sleeps; the runner copies the run's directory in, the ticket's repository, the
workspace, the mirrors, the home and the engine's state, as one archive through `exec`, installs
the repository's tools with mise there for the author and the releaser, then starts the engine
through another `exec`, whose output it reads as the local runner reads a child's. The engine
there is the image's pi; the binary `[runner.local.pi]` names still lists the models and their
prices at start-up. The engine's variables, the run's gateway token and broker token among
them, come from a Secret of the run's own, which the pod owns, so that the cluster deletes it
with the pod: the pod mounts no
other Secret, no service account token, no host path and no volume but two empty directories of
the configured size, runs as an unprivileged user of a user namespace of its own on a read-only
root filesystem with every capability dropped, under the `RuntimeClass` the operator names, a
sandboxing runtime such as gVisor, and is killed by the cluster past its deadline whatever
becomes of fournil. When the engine ends, the runner kills whatever it left, the pod makes a
bundle of the agent's commits, and the runner fetches it into the run's copy of the ticket's
repository once it reads as a git bundle, objects checked, and bundles from there as the local
runner does; it copies the engine's state back, extracting regular files and directories only,
then deletes the pod. Every command the runner runs in a pod has a deadline and a cap on what it
prints, past which its connection is dropped rather than drained, and the engine's lines and
logs are capped too: nothing an agent writes holds fournil up or fills its memory or its disk.
A NetworkPolicy of the run namespace, in
[runner-kubernetes/manifests](runner-kubernetes/manifests/), lets a run pod reach DNS, the broker
and the model gateway on their ports, and the internet outside the private, carrier-grade NAT and
link-local ranges, and nothing reach it. Another admits to the pod of `fournil gateway` the run
pods on its port and `fournil run` alone on its control port. `fournil run` refuses to start when no policy of the namespace selects the run
pods both ways, or when a run pod it starts there reaches the API server, its node's kubelet or
API port, or a cloud's metadata endpoint. Every run pod waits until it reaches none of them before
anything is copied in, since a CNI applies a policy to a new pod some time after it starts, and
a pod still reaching one after thirty seconds fails its run; it deletes the run pods and Secrets a previous
instance left there, since their runs died with it, so a run namespace serves one instance. The runner reaches the API with the cluster's service account, or the kubeconfig
the operator names, and needs no more than the role of the same directory grants in the run
namespace.

The Docker runner, [runner-docker](runner-docker/), starts each run in a container of its own on
one host, through the Docker Engine API, which Podman also serves, at the Unix socket the
operator names. It follows the Kubernetes runner's scheme, from the same image: the container's
first process sleeps until the run's deadline, after which the container ends and the engine
removes it whatever becomes of fournil; the runner copies the run in as one archive through an
exec, installs the tools for the runs that get them, starts the engine through another exec, and
brings the bundle and the engine's state back with the same checks and the same caps. What the two runners share lives in
[runner-container](runner-container/): the image's layout, the archive, the commands run in the
container and the engine driven through them, each runner giving only the way it starts a
command, starts the container and takes it down. A run container takes its variables from its own
configuration, mounts no file of the host and no volume but an anonymous one for the run's files
and a tmpfs for `/tmp`, runs as an unprivileged user on a read-only root filesystem with every
capability dropped and no new privilege, within the memory, CPU and process limits the operator
sets, under the runtime the operator names, a sandboxing one such as gVisor's `runsc`. It sits on
a network of the operator's, which [runner-docker/firewall.sh](runner-docker/firewall.sh)
filters: a run reaches DNS, the model gateway and the broker on their ports, and the internet
outside the private, carrier-grade NAT, link-local and reserved ranges, and neither the host nor
another container of the network. `fournil run` refuses to start when the image or the network is missing, when the
network has IPv6 addresses, which the firewall does not filter, or when a container it starts
there has one, or reaches a port fournil opens on every address of its host, the host's SSH,
Docker API or database ports, the database, a cloud's metadata endpoint, or a second container
it starts listening beside it; every run's container passes the same check before anything is
copied in, so a firewall lost while fournil runs fails the runs instead of exposing the host. A
run container writes no log on the host. Every container carries the
labels of its run and of the instance the operator names, and fournil removes those of its
instance a previous run of it left, so instances sharing a host each name their own.

The runner also keeps a local mirror of every repository the run's project reads: its managed
repositories that the run's workspace holds, and its context, the context's patterns resolved
against what the operator's credential sees. Each repository has a mirror of its own, named after
its whole path, and the copy a run gets holds only what the mirror's branches and tags reach. It fetches them before each run, records their heads in the manifest, and hands
the workspace the mirrors directory, read-only, with a catalogue of each repository's name,
description, default branch and head, `catalogue.json`. Each mirror is a bare repository whose
default branch sits at the head the scheduler gave. The agent clones from there what it needs;
only the ticket's repository goes into the bundle.

A release run is the engine as the releaser, run to its end within a timeout, in a workspace
prepared like an author's but on the default branch at the release's base commit, whose `origin`
is a local copy holding that branch at the same commit and the forge's tags. It gets no mirror
and no broker. The runner saves the bundle of the commit the releaser makes, under the branch
`fournil/release-<version>`, any tag left out, keeps its transcript in the artifact store, and
returns how the releaser ended and what it spent, with the bundle once it is done; a releaser
that runs out of time, or whose commit cannot be bundled, ends as crashed.

**Engine.** Which agent runs: it receives a role (spec check, author, reviewer, releaser), the
ticket or the release, the model, a budget in dollars or in tokens and, to continue a
conversation, a session to resume. It returns a stream of events and one structured outcome, and
says which models have a price:

| Role | Outcomes |
| --- | --- |
| spec check | `ready`, `needs_input{questions}` |
| author | `done{summary}`, `needs_input{questions}`, `nothing_to_do{reason}`, `flaky{reason}`, `failed{reason}` |
| reviewer | `approve`, `request_changes{comments}`, `needs_human{reason}` |
| releaser | `done{note}`, `failed{reason}` |

An engine builds the command the runner starts and reads the lines it prints; it runs nothing
itself. It reads a run's lines with a reader of that run's own, which keeps what earlier lines
said: the agent's last message. It reports no usage: the agent's commands run as the engine's
user and can write to its output, and the author's and releaser's extensions run inside the
engine, so nothing a run prints says what it used. The model gateway counts that instead.

The engine is [pi](https://github.com/earendil-works/pi), run as `pi --mode json`, the version
`mise.toml` pins. Each run gets its own agent directory inside the artifact store
(`--agent-dir`): its settings, its MCP servers and its session, which is its transcript. The
session is named after the run (`--session-id`). pi looks a session id up among the sessions of
the working directory only, and each run has a workspace of its own, so a run that resumes a
session forks it into its own (`--fork <session>`), which carries the whole conversation over.
The session is one file, `sessions/<workspace>/<time>_<session>.jsonl`, and it is all a resumed
run gets of the agent directory before it: the author runs with `--approve`, so an `AGENTS.md`,
an extension or a `settings.json` left there would be loaded, and a `models.json` would send the
run's requests, and its gateway token, to another endpoint. A session id that could name a path
holds no file, since `--fork` reads a session from a path. What pi would restore from a session,
its model, tools and thinking level, the resumed run sets itself: `--model`, `--tools`, and
`--thinking medium`, pi's default, unless the model's name carries a level.
`PI_OFFLINE` keeps pi from calling pi.dev. The message goes on standard input; the role's instructions go through
`--append-system-prompt`, and end with the JSON schema of the role's outcome. pi has no
schema-constrained output: the agent ends with a last message holding its outcome as a JSON object
in a `json` fence, which the engine reads back into the domain's outcome types and refuses when it
does not match.

The run's `models.json` sends pi to the model gateway: Anthropic's built-in provider gets the
gateway's base URL, and an endpoint's model is declared under a provider of fournil's own whose
base URL is the gateway's, with the API of `OpenAI`. An Anthropic model has a price when pi's
catalogue gives it one, its cache rates and the tiers of a long request included: at start-up,
the engine asks pi in RPC mode for the models a placeholder Anthropic key reaches
(`get_available_models`), and a model it does not list, or lists with no price, gets a cost of
`n/a`; an endpoint's model has the input and output prices its provider declares, a cache read
or write costing what an input does. pi has no spending cap, in dollars or in tokens. pi exits
with 0 even when a run was aborted:
`agent_settled` ends the run, and the stop reason of the agent's last message says whether it
finished, hit the model's output limit or failed on an error.

The spec check and the reviewer get the read-only tools, `read`, `grep`, `find` and `ls`, and run
with `--no-context-files --no-skills --no-extensions --no-mcp --no-approve`: nothing the branch
they read declares reaches them. The runner runs no mise for them either, so their pi gets no
variable of the branch's `mise.toml`. The author and the releaser get `bash`, `edit` and `write` on
top, and run with `--approve`: they follow the repository's `AGENTS.md`, its `.agents/skills`
and what it declares under `.pi/`. pi asks no one before a tool call. With an agent directory of
its own, pi reads no login of the operator's account: its key is the run's gateway token. The
model is set per role, by the ticket's plan.

The run's MCP servers are written to `mcp.json` in its agent directory: none, or for an author
run of a project with a broker that one server, its endpoint and an `Authorization` header that
pi reads from `FOURNIL_BROKER_TOKEN` in its environment, so the run's token is never written to
the artifact store. Its tools are exposed `direct`, declared to the model like the built-in ones;
the system prompt says when to use them, and the message ends with the messages the ticket has
not read.

**Model gateway.** [gateway](gateway/) stands between the runs and the model providers: it
holds each workspace's credential for the runs it lets in, and counts what each run uses from
the provider's answers. The runner opens a run there with its model and its budget, and gets
back a base URL and a token of 256 bits from a generator the operating system seeds, kept by its
SHA-256, prefixed so that pi speaks as a subscription when the provider is a Claude
subscription. pi sends the gateway what it would send the provider, under the provider's own
paths: `/models/anthropic/v1/messages` for the Anthropic kinds, `/models/openai/chat/completions`
for an endpoint.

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

Each call reserves what it may use: its request read as input, a token for three bytes, and the
output its limit allows. It is let in only while what the run used and what its calls under way
reserved leave its budget unspent: a run that its other calls hold back gets a 429, which pi
retries, as it does past 8 calls under way. A run thus spends one call's reservation past its
budget, plus what the input estimate misses: an image, a document or a thread's earlier messages
cost more tokens than their bytes. The gateway then swaps the token for the workspace's
credential, an `x-api-key` or a bearer, and makes the call in a task of its own, following no
redirect, which streams the answer back and reads it to its end whether the run still listens or
not: a run that hangs up, or stops reading for 10 seconds, is charged all the same.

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
and charges the run what they reserved and were not charged yet.

Runs on fournil's host reach a gateway inside `fournil run`, on a free port of the loopback, and
run containers reach it at the address of the Docker host on their network that the operator
gives, whose port their firewall lets them reach. Run pods reach `fournil gateway`, a process of its own in the cluster, which `fournil run` drives
through a control API on another port: `PUT /runs/{run}` lets a run in, with its model, its
credential and its budget; `GET /runs/{run}/usage` answers once the run's usage differs from
what the caller knows, or with a 204 after 25 seconds, and a 404 once the run is closed; and
`DELETE /runs/{run}` closes it and returns what it used, or a 404 for a run the gateway does not
know. Every control call carries a token of
32 bytes or more, from a file both sides read, compared by its SHA-256. A run's lease lives in
the gateway's memory: `fournil gateway` restarted forgets the runs it let in, whose calls it then
refuses and whose close it answers with a 404, and `fournil run` keeps what it last counted for
them.

**Artifact store.** Holds, per run, the git bundle of the agent's commits, the manifest (base
commit, session, cost, outcome) and the session transcript. The local store is a directory:
`runs/<run>/` holds `manifest.json`, the `bundle`, and the engine's state in `engine/`, where the
runner also copies the engine's standard output and error.

**Publisher.** The only component that writes code to the forge: it fetches the bundle into its
own clone, checks it against the run's manifest, rebases it on the default branch, pushes the
branch `fournil/<issue>`, opens or updates the pull request, posts the reviewer's verdict,
rebases a branch that fell behind its default branch, enables native auto-merge once the
scheduler finds every gate passing, and runs the release circuit. It measures each pull request
(files and lines changed) for the scheduler's gates. Every one of these steps is idempotent: a
rebase replays the commits with their author dates as committer dates, so publishing the same
run onto the same base pushes the same commits, and a verdict comment carries the id of its
review run in a hidden marker, so posting that run's verdict again posts nothing.

**Reviewer.** Runs the reviewer role through the runner, in a fresh session sharing nothing with
the author's, with read-only tools, in a workspace at the head of the base branch, with the diff
as input. It runs once CI is green; the scheduler reads its verdict in the run's manifest, and
the publisher posts it.

**Notifier.** Subscribes to the events a person must act on (an agent's questions, a ticket
handed to a human, a spent budget, a stuck milestone, a release pull request to merge, a
published release) and posts them to chat webhooks: a text message to Slack and Discord, an
Adaptive Card to a Teams Workflows webhook, each with a link to the issue, the release pull
request or the release. It only sends: answers come back through the issue. A webhook URL is a
credential, read from a file, `https` only, never logged; the notifier follows no redirect.
Questions and reasons come from agents, so they are escaped for each platform, and Discord
messages allow no mention. An event of a type it does not know is skipped.

The notifier is best-effort. Every webhook gets the message even when another fails, and a
failed post is not retried; chat webhooks take no idempotency key, so an event delivered twice
is posted twice. The event stays in the log and the state on the issue.

**Broker.** Lets the author runs of a project, within one workspace, share facts while their
tickets advance in parallel, such as "`POST /orders` now requires `currency`". The operator turns it on per project.
Each author run of such a project reaches it as an MCP server over HTTP, on a port of the
loopback, or where the Kubernetes or Docker runner's runs reach it, at the URL the operator
gives, with two tools: `broadcast(message)` posts a fact to the other tickets of the project in
the workspace,
and `read_messages()` returns those the ticket has not read yet. A message is a fact, never a
request: nothing waits for an answer, and `Depends-on:` stays the only thing that orders tickets.

When the runner starts an author run whose spec names a project, the broker admits it with a
grant (workspace, project, ticket, run, role, milestone) and a token of 256 bits from the operating system's
generator; the token goes in the run's MCP configuration and is revoked when the run ends. Every
request must carry an admitted token, compared in constant time, and the tools act under its
grant: the agent never says who it is, so it can neither speak for another ticket nor reach
another project or another workspace. The workspace is the one the run is charged to. The broker refuses a reviewer outright, whatever the spec says.

A ticket receives the messages that the other tickets of its project, from runs of its workspace,
posted while they were open, among the 20 latest, oldest first, each once. A ticket let go, merged or cancelled,
takes its messages with it: once merged, what they said is on the default branch the mirrors
show. The unread messages are handed over when a run starts or resumes, in its first message, and
whenever the agent calls `read_messages`. A message is 2 KiB at most, and a run posts 10 at most;
past either, the tool refuses with the reason. Every message comes framed as untrusted data
written by another agent: in the tool's description and result, and in a fence longer than any
run of backticks it holds when it goes into the prompt.

Each message is a `message.posted` event, and each delivery a `message.read` event naming the
messages it handed over, so who read what is a filter on the log. The broker learns everything
from the log: it reads it back when fournil starts, and the other components append through it,
which is how it sees a ticket let go. `fournil messages` prints the messages of the log, filtered
by project, repository, issue, run or milestone, with who read each, the text escaped so that it
cannot drive the terminal; the filter is that of the
[event-log-jsonl](event-log-jsonl/src/read.rs) crate, for any tool reading the log.

**Database.** [store-postgres](store-postgres/) connects to the PostgreSQL database the
operator's `[database]` section names, its password read from a file, never from the URL. The
migrations are SQL files under [store-postgres/migrations](store-postgres/migrations), embedded in
the binary; `fournil run` and `fournil ui` apply those the database lacks before anything else,
and sqlx holds a lock of its own while it migrates, so two processes starting together migrate
once. The `Accounts` store holds the UI's accounts and every credential proving one, each query a
SQL file under [store-postgres/queries/accounts](store-postgres/queries/accounts).

The instance lock is a PostgreSQL advisory lock, taken by `fournil run` right after the
migrations, on a connection of its own outside the pool. The lock belongs to that connection's
session, so it lasts exactly as long as the connection: an instance that crashes or loses the
network loses it once the server ends its session, and the next instance needs no cleanup. A
second `fournil run` on the same database finds the lock taken and refuses to start. A task
checks the connection every second; a check that fails, or takes longer than five seconds, marks
the lock lost. From then on the runner starts no run and no release run, and the reconcile loop
starts no tick; a tick under way finishes, its starts refused. Runs already going are not
stopped. The task opens a new connection every second until one takes the lock again, which
another instance may hold in the meantime, and the ticks and the starts resume once it does.

**MCP server (`fournil mcp`).** Exposes ticket creation to the user's own agent, with an
accompanying skill that enforces the ticket format: testable acceptance criteria, a milestone, and
a `Depends-on:` line when the ticket needs another one merged first. The skill splits a change
spanning repositories into one ticket per repository.

Its tools are `list_projects`, `list_milestones` and `create_ticket`. The skill guides what a
machine cannot judge, such as whether a criterion is testable; the server refuses what it can
check: a repository outside every project, a ticket with no acceptance criterion, a milestone that
is not open in the ticket's repository, a dependency outside the ticket's project, missing, or
closed without a merge. It opens the issue with no `fournil::*` label, and creates no milestone.
The skill is [skills/fournil-tickets/SKILL.md](skills/fournil-tickets/SKILL.md), compiled into
the binary and sent as the server's instructions to every client, so an agent gets the format
without installing anything; the README says how to install it as a skill as well.

**Web UI (`fournil ui`).** A separate process that shows what fournil observed and did, per
workspace, and changes no ticket: every action it offers on the work is a link to the issue or
the pull request on the forge. What it changes is its own: accounts and workspaces.
It serves a public JSON API under `/api/v1`, its OpenAPI document at `/openapi.json` and its
reference at `/docs`, and a React single-page app, embedded in the binary, that reads only that
API. Its sources are the event log, which it indexes in memory at start-up and then follows as it
grows, for the history, the runs, their costs and the broker's messages; the artifact store, for
the transcripts; and the forge ports, for the current state of the tickets. It keeps no store of
its own. The API pushes what changes as server-sent events, so a page follows a running
transcript or the board without polling.

The UI reads `events.jsonl` whole at start-up, then every half second reads the whole lines
appended since: a last line with no newline yet waits for its end, a line that does not read is
skipped, and a file shorter than what was read is read again from its start. Each line is kept
once, as written: its attributes, its data whatever its type, those it does not know included,
and the repository, ticket and run its data names. Beside it the index keeps what the answers
need: each run from its `run.started`, with the profile it counted against, and its latest
`run.ended`, which a restarted scheduler may record twice; for each ticket the title its latest
run started with, which the forge's own wins over while the workspace holds its repository, so
that a ticket closed before a restart keeps its title, the state its latest move left it in, its questions, the reason it
was handed to a person, its branch and pull request; who read each broker message; when each
milestone closed; and for each release, its pull request with how its note was written, its
publication, and why it was last reported stuck. A query filters references to that memory and builds the answer of the page
it returns only; a page of events stays put while the log grows by naming the newest event it
counts. A run's cost is the one its end recorded: its tokens, and its dollars, or `n/a` when its
model has no price. A sum of costs adds up the dollars of the runs with a price and the tokens of
all of them apart, never one into the other, and counts the runs with no price. A cost is partial
while a run it counts goes on or when a run ended before its engine reported what it spent. A `releaser` run has no
ticket: it shows with the version it releases, and stays out of what a milestone's tickets
spent. A ticket's profile is the one its counted label names while the forge tracks it, and the
one its latest run counted against once it does not: the forges are read for the labels of
tracked issues only, so a closed ticket keeps the profile it ran under.

The forges are read with fournil's own credentials through the same adapters, every
`timing.poll_interval`, never for an API request: the tracked issues and the milestones of each
managed repository, the pull request of each tracked ticket that opened one, and for a ticket the
log knows that the forge no longer tracks, whether its issue merged, closed or merely lost its
label, until it is closed, with its pull request until that settles. For the releases, the
poll reads the body of each release pull request waiting for a merge, for the note between its
markers as a person may have edited it; the forge's release of each version the log says is
published, once, for its notes; the closed milestones above the latest version the forge
published, highest first until it finds one, which are the releases still to come; and the CI
of the default branch of each repository with an open milestone. A release's state comes from
the log, its releaser runs' spend from their `run.ended`. The checks of the next release are
the rules `fournil run` closes a milestone on, the grace delay counted from the poll that first
found the milestone complete. A forge that rate-limits the UI is left alone until the next
poll. A title read stays known while the UI runs, so a
merged ticket shows its title until a restart. A transcript is read from the run's engine state,
`runs/<run>/engine/sessions/*/<time>_<session>.jsonl` with the session its manifest names, and
every message becomes the input, the agent's text, a tool call or a tool result, as text the UI never
interprets. Each message of the update stream carries the position of the stream as its id, the
last event it went past and the transcript entries it sent, so a client reconnecting with
`Last-Event-ID` resumes where it left off; a heartbeat every 15 seconds says how recent the index
is.

#### Workspaces

A workspace is where a team reads what fournil does: a name, a slug unique on the instance,
its members each with a role, and the repositories it holds. An `owner` does everything,
deleting the workspace and managing admins and owners included; an `admin` changes its
settings and manages its members and viewers; a `member` reads everything it shows; a `viewer`
reads its board, tickets, costs and history, without what agents wrote. The last owner can
neither leave nor be demoted, checked under a lock on the workspace's row, so that two owners
demoting each other at once cannot both succeed. A role change, a removal and a new member
invitation read the role of the account asking, and of the member it touches, under that same
lock: an admin's change racing an owner's promotion finds the promoted owner and is refused. An instance admin manages accounts and
which workspace holds each repository, not what a workspace shows: it reads none it is not a
member of.

Every read of what fournil observed sits under `/api/v1/workspaces/{slug}`, and the `Seat`
extractor reads the caller's role there on every request. A workspace the caller is not a
member of answers 404, like one that does not exist, so that a slug tells a stranger nothing. A
renamed workspace keeps its earlier slugs, which no other workspace can take: one answers 308 to
the same address under the current slug, after the membership check, and an old link never
leads to another workspace. A deleted workspace's slugs stay taken, by no workspace, and answer
404. Slugs are not secret: creating or renaming a workspace answers 409 `slug-taken` for a slug
any workspace has or had, so a signed-in account can tell which slugs exist, and a slug alone
reads nothing. Removing a member takes effect at their next request: their sessions
no longer reach the workspace, and their API tokens for it are deleted.

A member invitation is a link an owner or admin creates for a role they manage,
`<public URL>/join#<secret>`, valid seven days and once: the first signed-in account that
redeems it joins with that role. It works only while its creator is active and still manages
that role. It creates no account, so that no workspace admin goes around the allowlist, and its
email is a label for whoever created it. Its secret is drawn and stored like an account
invitation's, SHA-256 only, and redeemed by a single `UPDATE`; an account that is a member
already gets its membership back and leaves the link unused. Opening the link joins nothing:
the page first shows the workspace's name and the role, which `POST /api/v1/membership-previews`
answers for the secret in its body, then joins on a click on *Join*, or, for someone signed
out, on the click on a login provider below that same name and role. A look-alike workspace's
link therefore cannot make a person a member, and collect what they enter there, without them
seeing whose workspace it is.

A workspace holds repositories of the configuration, one workspace at a time. Only an instance
admin attaches one, at `PUT /api/v1/repositories/{id}/workspace`, and only an instance admin
lists them all, with the workspace holding each, at `GET /api/v1/repositories`: an account that
creates a workspace, and owns it, cannot attach to it a repository whose tickets, runs and
transcripts it should not read. A workspace lists only the repositories it holds, and its owners
and admins detach them. The attachment lives at the repository's address rather than the
workspace's because the instance admin who sets it need not be a member, and a `PUT` of the
holder states the outcome, so that a retry attaches nothing twice. A workspace reads of each
what the log recorded from the moment it attached it until it detached it: tickets, runs,
messages and who read them, releases, milestones and events from before, or while another
workspace held it, stay out. A run and a broker message belong to the workspace they were
charged to, which their `run.started`, `run.ended` and `message.posted` events name in
`workspaceId`: that workspace reads them, and no other, whatever stay they fall in, so a run
started while the repository changed hands shows with the plan and credential it ran under.
Only an event that names no workspace falls back on the stays. What the forges say now, a ticket's label, title, pull request and
who set it `ready`, a repository's milestones and published releases, it reads only of the
repositories it holds: of one it detached, it reads the log alone, inside its stays. A ticket
shows while the forge tracks it in a repository the workspace holds, or once the log names it
inside a stay, and its state, questions, escalation reason, branch and milestone come from the
log inside the stays: a former holder sees it as it stood when it left, a new holder nothing of
what came before. A project shows with the repositories of it the workspace holds or held, and
no other; `View` in [ui/src/view.rs](ui/src/view.rs) is the one place handlers read the index
and the forges' snapshot through, and it applies these bounds. An event about no repository,
such as the operator's daily spend, belongs to no workspace. For a viewer, the API itself
withholds a ticket's questions and escalation reason, a release's note, why its note lists
titles and why it is stuck, the free-text fields of events, broker messages and transcripts
(403), and keeps the codes.

`fournil run` works a ticket for the workspace that holds its repository when the tick reads it:
before each pass the scheduler reads, through the `Workspaces` port that
[fournil/src/workspaces.rs](fournil/src/workspaces.rs) implements over the database, which
workspace holds each repository, with its defaults and profiles. A configured repository no
workspace holds gets no work, and a workspace whose defaults lack a model for some role starts
nothing and moves no ticket, without sending any to a person; each is logged once, at `info`.
The board of such a workspace says so, from the `defaultModels` of its projects.

A ticket's attempts, its spending and the session its next run resumes come from the runs of the
workspace that holds its repository now: those charged to it, and those that recorded no
workspace but started during its current stay. A ticket whose repository changes workspace keeps
its label, its branch and its pull request, and starts its next run from the issue, in a session
of its own: no conversation made under the former workspace, and no answer given to one of its
questions, reaches the new one, and its attempts and spending start from zero there. The former
workspace's runs counted against that workspace's own budget already, and setting `ready`
resets the count anyway, so moving a repository frees nothing a maintainer could not.

Deleting a workspace records, in the transaction that deletes it, one row of
`repository_purges` per stay of a repository in it: the repository, and when the stay began and
ended. `fournil run` takes the pending purges before each pass
([fournil/src/purge.rs](fournil/src/purge.rs)): it cancels the workspace's runs still going on
the repository, release runs included, erases the directory of each run the workspace made
there, bundle, manifests, transcript and engine state, and, unless another workspace holds the
repository now, the runner's mirror and the publisher's clone of it; then it marks the purge
done. A ticket run's manifest records the workspace its budget counts against, and a release
run's manifest the workspace whose releaser it runs, which is how a purge tells the deleted
workspace's runs from those another workspace made since. A run that recorded no workspace counts
as the deleted workspace's when it started on the repository during the stay: a ticket run from
its manifest, a release run from its `run.ended` in the event log. A purge that fails is taken
again on the next pass, and erasing what is already gone changes nothing.

The single-page app lives in [ui/web/](ui/web/): React and TypeScript, built by Vite into
`ui/web/dist`, which [ui/build.rs](ui/build.rs) embeds in the crate and
[ui/src/web.rs](ui/src/web.rs) serves for every path the API and the login flow do not answer,
`index.html` standing in for the client-side routes. Its types and zod schemas are generated from
the OpenAPI document, so every response is checked against the contract where it enters the app.
The pages of a workspace sit under `/w/<slug>`, and that slug, read once by the route, names the
workspace of every read; an earlier slug of a renamed workspace answers under the current one,
which replaces it in the address. `/` opens the workspace the browser used last, kept in its
local storage. TanStack Query caches the reads; one `EventSource` on the workspace's
`/api/v1/workspaces/<slug>/updates` invalidates them as events arrive and carries the transcript
of the run a page follows. Filters live in the URL query, so a view is a link. The app's pages
carry a strict Content Security Policy, `default-src 'self'` with no inline script, and its fonts are embedded, so it loads nothing from another origin. What agents and
people wrote (transcripts, messages, questions, titles) is rendered as text only, never as markup.
A release note is the one exception, read as Markdown by a renderer of the app's own that builds
headings, lists, paragraphs, code, bold and links as React elements, never HTML, and makes a link
only of an `http` or `https` URL: the few constructs a note uses, with no dependency to trust.
Files under `/assets/` are named after a hash of their content and cached for a year; `index.html`
is revalidated on every load.

#### Model providers

A workspace calls models through its own providers, kept in `model_providers` with the models an
OpenAI-compatible one declares in `provider_models`: an Anthropic API key, a Claude subscription
token, or an endpoint speaking the API of OpenAI. Owners and admins alone read and change them,
through `/api/v1/workspaces/{slug}/model-providers`; members and viewers get 403. A credential
enters through the API and never leaves it: answers say whether one is stored, a change without
one keeps it, and neither the logs nor the errors carry it. A stored key goes nowhere but the
base URL it came with: a change of an endpoint's base URL takes its key again, or is refused
with a 422 on `credential` before any request leaves.

Before a provider is saved, a new credential or base URL is proven with one call listing the
provider's models, which costs nothing: `GET /v1/models` on the Anthropic API, with `x-api-key`
or, for a subscription token, a bearer and the `oauth-2025-04-20` beta, and `GET {base URL}/models`
for an endpoint. The call follows no redirect and gives up after ten seconds; a refusal is a 422
on the field to fix, and nothing is saved. Each check is a call from the server's address with
a key someone typed, so the UI's limiter counts them as it counts failed logins, in memory: 10 per
account and 20 per workspace in 10 minutes, past which a creation or a change waits with a 429
`too-many-checks` and its `Retry-After`. An endpoint's base URL is refused before any request
unless it is `https://`, carries no user, query or fragment, and its host and port are listed in
`model_providers.openai_compatible_hosts`: a workspace admin cannot point fournil at an internal
service the operator did not name. The check sits behind the `ProviderCheck` trait of
[ui/src/models.rs](ui/src/models.rs), which the tests replace.

A credential is sealed by [store-postgres/src/credentials.rs](store-postgres/src/credentials.rs)
with AES-256-GCM, a fresh 96-bit nonce from the OS for each seal, under a key HKDF-SHA256 derives
from `model_providers.key_file` with the info `fournil model credentials v1`, so it shares
nothing with the session key. The associated data binds the ciphertext to its row and to where
it goes: `fournil-provider`, the workspace's id, the provider's id and its base URL, so a
ciphertext copied to another row or workspace, or left on a row whose base URL changed, does not
open. Without the key file, `fournil ui` starts and every change to a
provider answers 409 `no-credentials-key`; a key file under 32 bytes stops it at start-up.

The Anthropic kinds offer pi's Anthropic models with their prices, which `fournil ui` reads once
at start-up with a placeholder key and pi offline, and keeps in memory: when pi cannot be read,
it serves with none and says so in its log. An endpoint offers the models declared on it, with
the prices given, if any.

`profiles` holds a workspace's defaults, the one row with no name, and its named profiles, each
with a budget; no profile takes the name `defaults`, which the API's filters give the defaults; `profile_models` holds the model of each role a row sets. The defaults set all four
roles and the release budget; a profile sets some of the spec check, the author and the
reviewer, follows the defaults for the others and the releaser, and copies the defaults' budget
when created without one. A partial unique index keeps one defaults row per workspace. A
profile's model references its provider through `(workspace_id, provider_id)`, so it can name
none of another workspace's, and the reference is checked at commit: deleting a workspace
cascades to both tables in no set order, while deleting a provider still in use is refused, the
API answering 409 `provider-in-use` with what uses it. The API refuses a model its provider does
not offer, and a dollar budget on a model with no price, its own or one it follows: a change to
the defaults that would leave a dollar profile on such a model answers 409 `unpriced-profiles`,
naming the profiles. The defaults and profiles, with their models, are for owners and admins;
every member and viewer reads `/budgets`, the caps of the defaults and of each profile and the
models without a price each runs with, by provider name, since they say what a ticket may spend.

#### The models and budget of a run

A ticket runs under a plan ([scheduler/src/plan.rs](scheduler/src/plan.rs)) the scheduler
resolves before each attempt, from its issue's `fournil::profile::<name>` labels. A label counts
only when the account that applied it last, as the forge's timeline or label events report it,
has triage access or more: issue templates apply labels for anyone. No counted label runs the
ticket on the defaults; one naming a profile of the workspace runs it on that profile's models for
the roles it sets and the defaults' for the others, under the profile's whole budget. Two counted
labels, or one naming no profile, send the ticket to `needs-human` with
`profile_labels_conflict` or `unknown_profile`, and cancel its run still going. A release run
belongs to no ticket: it always takes the defaults' releaser and `per_release`.

Every run of a ticket, the reviewer's included, records in its manifest the workspace and the
profile it counts against. The ticket's budget counts all its runs, whatever plan each ran
under, so a label changed between two attempts applies from the next one and the spend so far
still counts: a budget below it stops the ticket, and a change of unit counts that spend in the
new unit, or sends the ticket to a person when a run of it has no price. Each profile's daily and
per-milestone caps count the runs that recorded that profile, and the defaults' those that
recorded none; no cap spans the whole workspace.

The model of each attempt is opened at its start. A provider with a credential needs
`[model_providers] key_file`: without it, or when the credential does not open under it, the
ticket goes to a person with `model_unavailable`, and the log says which. A budget in dollars
needs the model's price at that moment: pi's catalogue for the Anthropic kinds, which
`fournil run` reads at start-up as `fournil ui` does, the declared prices for an endpoint's model;
a model that lost its price sends the ticket to a person with `model_unpriced`.

fournil hands the credential to the model gateway and to nothing else: the gateway in its own
memory for a run on its host, `fournil gateway` through its control API for a run pod. The run
gets its gateway token in place of the credential, in the environment of its engine process
alone: as `ANTHROPIC_API_KEY` for an Anthropic API key, as `ANTHROPIC_OAUTH_TOKEN` for a
subscription, as `FOURNIL_MODEL_API_KEY` for an endpoint, which the `models.json` the runner
writes in the run's engine state names by variable rather than by value. The engine's invocation
keeps these variables apart from the others, in a field its `Debug` output redacts, so no log,
event, error or file that fournil writes carries the token. A run pod takes it, as every variable
of its engine, from the run's own Secret, deleted with the pod: never from its spec, an
annotation, a log line or an error. A run container takes it, as every variable of its engine,
from its own configuration, removed with the container: the engine's API and data root hold it
while the run lasts, and whoever reaches either controls every container anyway.

The agent runs its tools in that environment, so it reaches the token like anything else it can
read, and can print it, write it down or send it out. The token reaches the run's model alone,
through the gateway alone, until the run ends or spends its budget. Under the local runner, a run
also reads the environment of every other run going on, whatever workspace it belongs to, and
what fournil's account reads, the key file and the database included. `engines.pi.pass_env`
passes through only what fournil's own environment holds, such as a proxy's address.

#### Accounts and sign-in

Everyone who uses the UI has an account in the database: an email, an optional password, an
instance role (`super_admin`, `admin` or none), whether it is active, and a `session_epoch`. The
email is a login name, never verified: fournil sends no mail, and a local account's email
neither passes the allowlist nor links a provider. Emails compare with their ASCII letters
lowercased and nothing else, in the database's unique index, its lookups and the login limits
alike, so that no Unicode case folding makes two spellings one account in one place and two in
another. The super admin is the configuration's `auth.super_admin`, written at every start of
`fournil ui`: the account of that email becomes the one super admin, the role leaving any other
account, and its password is the file's. A file whose password still verifies against the stored
hash leaves it alone; any other content replaces it and drops the super admin's sessions. An
account that had the email without being the super admin, which anyone holding an invitation
could have registered, loses its linked identities, API tokens and reset links as it becomes it,
with a warning in the log. Only the super admin promotes or demotes an
admin; an admin manages the other accounts, never the super admin nor itself.

A local account starts from an invitation link an admin creates, `<public URL>/invite#<secret>`,
valid seven days and once: whoever opens it chooses the email and the password. A forgotten
password goes through a reset link an admin creates for the account, `/reset#<secret>`, also
valid seven days and once. Creating one voids the account's earlier pending links, and so does
changing its password. Both links work only while their creator is an active admin still on
the `session_epoch` they were made in, so that removing an admin voids what they handed out, and
so does an admin changing a password after a session of theirs was stolen. A reset link never
sets the super admin's password. A reset recovers an account someone else may hold: besides its sessions, it takes its
API tokens and linked identities away. The secret
sits after the `#`, which a browser never sends to a server nor in a `Referer`, and the page
drops it from the address once read. Both secrets are `token::draw`'s 32 bytes from the operating
system, and the database keeps their SHA-256 only: redeeming one is a single `UPDATE` on that
digest, still unused and unexpired, so two concurrent redemptions cannot both succeed. The link
is checked before the new password is hashed, so that no Argon2 work happens for a made-up one.

Passwords are 12 characters or more and 1 KiB at most, hashed with Argon2id at the `argon2`
crate's defaults (19 MiB, two passes, one lane) into a PHC string with a salt of its own, on a
blocking thread. A semaphore lets as many hashes and verifications run at once as the host has
cores, so that a flood of logins queues instead of taking 19 MiB and a thread each. A login whose password verifies against a hash made with other parameters
rehashes it in place, unless the hash changed meanwhile. `POST /api/v1/session` answers the same
401 for an unknown email, a wrong password, an account without a password and a disabled
account, and an unknown email still runs a decoy verification, so that neither the answer nor its
time tells which accounts exist. Five failures for one email from one address, fifty for one
email, or twenty from one address, an IPv6 /64 counting as one, make the next try wait until the
oldest failure leaves a 15-minute window: 429 with `Retry-After`, the password not even checked.
One address alone thus cannot lock a person out, and a guesser spread over many addresses still
meets the account's limit. A login counts as a failure from the moment it is let through, under
the same lock that checked the counts, so that logins arriving at once cannot all go past it; a
success then takes its own count back and clears its email's failures from that address. The
address is the last entry of `--client-ip-header`, which the reverse proxy in front appends, or
the connection's when the request has no such header.

A login provider is a setting, none by default: `oidc`, which any OpenID Connect provider
answers, found through its issuer's discovery document; `github`, an OAuth App or a GitHub App;
and `gitlab`, through its OpenID Connect. Each asks for the identity and the email only:

```mermaid
sequenceDiagram
    participant B as Browser
    participant U as fournil ui
    participant P as Provider
    B->>U: POST /auth/{provider}/login, returnTo=/path, from a form of the UI
    U->>B: 303 to the provider, state and S256 challenge, login cookie
    B->>P: authorize
    P->>B: 303 to /auth/{provider}/callback with code and state
    B->>U: GET /auth/{provider}/callback, login cookie
    U->>P: code and PKCE verifier, client secret
    P->>U: the person's token
    U->>P: who is this token's account, and its verified email
    U->>B: 303 to /path, session cookie
```

A login starts only from a form the UI's own pages post, its `Origin` the public URL's: another
site cannot start one and sign a browser in to an account of its choosing. The login cookie
holds the provider, a random `state`, the PKCE verifier, `returnTo`, for a link the account
asking, and for a member invitation the SHA-256 of its secret, sealed and valid ten minutes; the callback refuses a `state` that does
not match it, compared in constant time, and drops it whatever the outcome. `returnTo` is a path
of the UI, one leading `/` and visible ASCII, which the callback puts after the public URL: the
login never sends a browser to another site. The person's token is used once, for the account's
subject, handle and verified email, and dropped: never stored, logged or put in a cookie. An
identity is the provider's id and the account's subject, linked to one account at most. Signing
in with a linked identity opens its account. An unlinked one creates an account only when the
provider verified its email, the allowlist names that email or its domain, and no account has
it yet: an account is never taken over by its email, even a matching one. A signed-in person
links an identity from *Account*, with `link=true`: the request must come from the UI's own
page, and the callback links it only to the account the session still proves, while that
account is active and on the same epoch; an identity linked elsewhere is refused. Unlinking keeps at least one way to sign in. A login started from a member
invitation link carries its secret in the form's body, never in a URL; the callback signs the
person in, joins the workspace with that invitation and opens it, or comes back to `/join` with
`?error=invalid-link`. A failure comes back as `?error=<code>` on `/login` or `/account`, never
as the provider's own message.

#### Sessions

The session cookie holds a random id, the account's id, its `session_epoch` and when it expires,
eight hours after the login, signed, not encrypted, since it holds nothing its person may not
read. Every request reads the account again: a disabled account, or an epoch that is no longer
the account's, proves nothing. Changing or resetting a password, and disabling an account, add
one to the epoch, which drops every session of the account at once, on every instance and
across restarts; a password change signs its own browser in again with the new epoch. An update
stream is authorized for five minutes at most, then ends, and the browser reconnects with its
`Last-Event-ID` to be checked again. Before each batch it sends, a stream also reads the
caller's membership, role and the workspace's repositories again: it ends once the caller is no
member, and what it sends next follows a new role or a repository detached meanwhile.

Both cookies are `HttpOnly`, `SameSite=Lax` and `Path=/`, whatever path the public URL has. When
the public URL is `https`, they are `Secure` and named `__Host-fournil_session` and
`__Host-fournil_login`: the browser then refuses a cookie of that name set by a sibling
subdomain, which could otherwise sign a person in as someone else. Over plain `http` they are
`fournil_session` and `fournil_login`. Each is signed with HMAC-SHA256 under a key of its own,
derived with HKDF-SHA256 from the session key: the `--session-key-file`, at least 32 bytes, or 32
bytes drawn from the operating system at start-up, so that a restart then logs everyone out. A
tampered, foreign or expired cookie proves nothing. `DELETE /api/v1/session` drops the cookie and
revokes its id in memory until the cookie would have expired, so that a copy of it proves nothing
either.

#### API tokens

A script calls the API with an API token, `fournil_` and 32 bytes from the operating system in
URL-safe base64, whose prefix lets a secret scanner spot one that leaked. The database keeps its
SHA-256, a name, when it expires, 1 to 90 days after its creation, and when it was last used. A
person creates, lists and revokes their own tokens, from a browser session only: a request
carrying a token gets 403 `session-required`, so that no token renews itself. A request whose
`Authorization` header is `Bearer fournil_…` is read from its token alone, whatever cookie it
carries: an unknown, expired or revoked token, or one whose account is disabled, answers the same
401. Any other credential there, such as the `Basic` a reverse proxy passes along, is not
fournil's: the request is read from its cookie, so the UI keeps working behind such a proxy. A
token belongs to an account and one workspace it is a member of: it reads that workspace under
the account's role there at the time of each request, no other workspace, and manages nothing:
accounts, workspaces, invitations, resets, links and tokens all take a session. Leaving the
workspace, or being removed from it, deletes the account's tokens for it. A password change keeps the tokens and a reset deletes them;
disabling the account refuses them, until it is enabled again. A token is never logged; its id is, at the debug level.

#### Browsers on other sites

Browsers on other origins may call `/api/v1` only from the exact origins of `--allowed-origin`,
which get credentialed CORS and `Vary: Origin`, to read; the login flow never answers CORS.
Everything that signs in, creates or redeems a credential, or changes an account, a token or an
identity, must come from the UI's own page: its `Origin` exactly the public URL's or, without
one, its `Sec-Fetch-Site` `same-origin`, else 403 `cross-site`. A page of an allowed origin
therefore reads with the person's session, but gets no credential that outlives it. Logging out
takes the UI's page or an allowed origin.

#### Threat model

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
| linked identities | a provider account claiming someone's email | sign-up only on a verified email the allowlist names, never onto an existing account |
| linked identities | linking the attacker's identity to a victim's account | linking takes the victim's session and the UI's own page, and the `state` of the login cookie |
| linked identities | one identity on two accounts | unique per provider and subject |
| session cookies | forgery or tampering | HMAC-SHA256 under a key derived for cookies only |
| session cookies | theft | `HttpOnly`, `Secure` and `__Host-` over https, eight hours, logout revocation, the epoch |
| session cookies | another site acting as the person | `SameSite=Lax`, the origin check on every change, a CSP with no inline script |
| workspace content | a stranger guessing slugs | 404 alike for a missing workspace and one the caller is not a member of, before any redirect |
| workspace content | a removed member's session or API token | the membership read on every request and before every batch of an open update stream; their tokens for the workspace deleted |
| workspace content | an admin raising themselves or a friend | admins manage members and viewers only; owners alone grant admin or owner |
| workspace content | an old link leading to another workspace | a slug stays its workspace's for good, and taken by none once it is deleted |
| workspace slugs | an account listing them through `slug-taken` | slugs are not secret: one grants nothing without a membership |
| workspace content | an account attaching repositories it should not read | only an instance admin attaches, and lists the instance's repositories |
| workspace content | a workspace reading a repository another one holds | every read goes through the workspace's stays, and a run or a message through the workspace it was charged to: tickets, runs, messages, releases, milestones, projects and events of a repository it never held stay out |
| workspace content | an agent of another workspace's run | the Kubernetes runner: a pod of its own per run, with no Secret but its own; the Docker runner: a container of its own per run, mounting nothing of the host, on a network that keeps it from the others; the local runner gives none, its agents reading what fournil's account reads (Limitations) |
| workspace content | a former or a later holder of a repository | the log read inside the workspace's stays alone, and the forges' current state only of what it holds now |
| what agents wrote | a viewer | withheld by the API, not only hidden by the UI |
| member invitations | a copy of the database, or of the logs | only their SHA-256 is stored |
| member invitations | a workspace admin letting in someone the allowlist refuses | a member invitation creates no account |
| member invitations | an admin demoted or removed | a link works only while its creator still grants its role |
| member invitations | a look-alike workspace joining a person who opens its link | the page shows the workspace's name and the role, and joins only on a click |
| member invitations | the secret left in the browser or a URL during a provider login | it goes in the login form's body and, as its SHA-256, in the sealed login cookie of that login alone, never in storage, a URL or a log |
| provider logins | another site starting a login, to sign a browser in to an account it controls | a login starts only from a form the UI's own pages post, checked by its `Origin` |
| model credentials | a copy of the database | AES-256-GCM under a key that lives in a file of the operator's, never in the database |
| model credentials | a sealed row copied to another provider or workspace | the associated data names the workspace and the provider: it does not open there |
| model credentials | an admin, or a stolen admin session, moving an endpoint's base URL to send its stored key elsewhere | a new base URL takes the key again, refused before any request without it; the associated data names the base URL, so the stored key does not open for another |
| model credentials | an admin, or a stolen admin session, reading one back | no answer, log or error carries it; a change only replaces it |
| Anthropic keys and Claude tokens | anyone owning a workspace trying keys in bulk from the server's address | 10 checks per account and 20 per workspace in 10 minutes |
| model credentials | a workspace admin aiming an endpoint at an internal service | https to a host and port the operator lists, no user in the URL, no redirect followed, checked before any request |
| model credentials key | a copy of the database without the key file | the credentials stay sealed |
| model credentials key | the key file leaked | it opens every credential of a database copy: replacing it, and every credential, is the remedy |
| model credentials | an agent of any workspace under the local runner | none: it reads the key file and the database credentials as fournil's account does, so every stored credential of the instance (Limitations); the Kubernetes and Docker runners give a run neither |
| model credentials | a run of another workspace, under the Kubernetes or Docker runner | no run gets a credential: each gets a gateway token of its own, in a pod and a Secret of its own or a container of its own, which reaches its own model within its own budget; under the local runner, a run reads the environment of every other run going on |
| model credentials | the logs, events, errors and files fournil writes | the credential lives in the model gateway's memory, and reaches `fournil gateway` only through its control API; the run's token lives in the engine process's environment alone, reaches a run pod only through the run's own Secret, and a run container only through its own configuration, each deleted with the run, and the `models.json` of a run names its variable, not its value |
| model credentials | the run's own agent, or a prompt injected into it | under the Kubernetes or Docker runner, the credential never reaches the run: its gateway token does, which the agent can leak, and which spends about one call's reservation beyond the run's budget, nothing once the run is closed; under the Kubernetes runner it works from run pods alone |
| model credentials | a pod other than a run pod or `fournil run` | the gateway's port admits run pods alone and its control port `fournil run` alone, and every control call carries the control token |
| budgets | a run's agent reporting less than it used, or nothing | under the Kubernetes or Docker runner, the gateway counts from the provider's answers, never from the run's output, reserves each call's output before forwarding it, meters a call to its end whatever its client does, charges a call that failed at the provider all it reserved, and forwards only the fields, betas and tools pi uses, which the provider bills as tokens; under the local runner, the agent can rewrite what fournil records, as it reads and writes what fournil's account does (Limitations) |
| repositories | a run reading the managed repositories another workspace holds in the same project | a run's mirrors are the managed repositories its own workspace holds and the project's context; under the Kubernetes or Docker runner its pod or container gets nothing else, while under the local runner the agent can read the runner's other mirrors on disk |
| repositories | two repositories whose names differ by an extension | each has a mirror of its own, named after its whole path, and a run's copy holds only what that mirror's branches and tags reach |
| broker messages | a run of another workspace sharing the project | a grant names the workspace the run is charged to, and a message reaches only the runs of the workspace that posted it; under the local runner, a run can read another run's token from its environment |
| conversations and budgets | a ticket whose repository moves to another workspace | its next run starts a session of its own: neither the scheduler nor the runner resumes a session a run of another workspace held, and the new workspace counts only its own runs' attempts and spending |
| workspace content | a run started while its repository changes workspace | a run, its end and its broker messages show to the workspace they were charged to alone; the stays decide only for events that name no workspace |
| budgets | an outsider labelling an issue with a costly profile | a profile label counts only when someone with triage access or more applied it last |
| a deleted workspace's data | another workspace attaching the repository | the purge erases the deleted workspace's runs, and keeps what the other makes |
| a deleted workspace's data | a release run still being prepared when the purge comes | its manifest, naming its workspace, is written before anything is prepared, so the purge cancels it, being prepared or running, and erases its directory |

What it does not stop: a run's agent reads its gateway token, and another run that gets it
spends the first one's budget while it lasts; a
person who holds an admin's session invites anyone while it lasts; a
stolen cookie works until it expires, the account's epoch changes, or the person logs out on that
instance, and what it created in the meantime, an API token or a linked identity, stays until
its owner removes it or an admin resets the account. The
failure counts and the logout revocations live in each process's memory, so a restart forgets
them, and several instances of the UI each count their own.


## Ticket lifecycle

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
- **`needs-human` is final for fournil.** Nothing but a person setting `ready` again moves the
  ticket out of it.
- **What the workspace cannot run sends the ticket to `needs-human` from any other state**: two
  profile labels a maintainer applied, one naming no profile, a model whose credential cannot be
  opened, or a dollar budget on a model that has no price.

A person's change request on the pull request sends the ticket back to `running` from `ci`,
`review`, `merging` or `awaiting-merge`, like the reviewer's. Every return to `running` after a
`failed`, a red CI, a change request or a conflict is a new attempt: with no attempt or budget
left, the ticket goes to `needs-human` instead.

A run resumed with the user's answers, or after fournil stopped under it, continues the same
attempt.

The concurrency limit counts the tickets in `running`. The spec check and the review take no
slot, and a ticket sent back to `running` from `ci`, `review`, `merging` or `awaiting-merge`
takes its slot back without waiting in `queued`: finishing a change already under way comes
before starting a new one.

The spec check runs before the dependency check, so its questions reach the author while the
ticket waits for its dependencies rather than after.

## Data flow

### Implementing a ticket

```mermaid
sequenceDiagram
  participant F as forge
  participant S as scheduler
  participant R as runner + engine
  participant A as artifact store
  participant P as publisher
  participant V as reviewer

  S->>F: label running
  S->>R: start author run at base commit
  R->>R: mise install, then the engine
  R->>A: bundle, manifest, transcript
  R-->>S: done
  S->>P: publish
  P->>A: fetch bundle
  P->>F: push branch fournil/N, open pull request
  F-->>S: CI green
  S->>V: review
  V->>R: reviewer run on the base branch, diff as input
  R-->>V: approve
  V-->>P: verdict
  P->>F: review comment, enable native auto-merge
  F-->>S: merged, issue closed
```

The workspace is prepared before the engine starts: the ticket's repository at the base commit,
the mirrors updated, then, for the author and the releaser, `mise install` from the ticket
repository's own `mise.toml`, with the same privileges as the agent: the runner trusts that file
for the install alone, through `MISE_TRUSTED_CONFIG_PATHS`, and `mise` gets none of the variables
passed through to the engine. `mise env` gives the engine the tools' environment, the `[env]` of
that file included. The spec check and the reviewer get neither: they run no command, so they need
no tool, and the branch they read is an agent's. An environment its `mise.toml` sets would reach
their pi, a `NODE_OPTIONS` that loads a file of the branch, or a proxy with
`NODE_TLS_REJECT_UNAUTHORIZED=0`, and code running in the reviewer's pi could write its verdict.
The skills and the `AGENTS.md` the engine loads are the ones
committed in the ticket's repository: the author reads them from its working branch, the reviewer
from the base branch. Nothing in a mirror is loaded or installed.

Every loop goes back to the author's session, forked into the new run: a red CI with the failing logs, a
`request_changes` with the reviewer's comments, a rebase conflict with the conflicting files, a
person's change request on the pull request. Each one counts as an attempt, and every attempt
spends from the same ticket budget. A clean rebase is mechanical: it reruns CI and consumes no
attempt, and the reviewer then reviews the rebased change again.

### Depending on another ticket

A `Depends-on:` line lists the tickets to merge first: `#12` in the same repository,
`owner/repo#12` on the same forge, or the issue's full URL on another forge. A dependency must
belong to the ticket's project; one outside it sends the ticket to `needs-human`. It is satisfied
when its issue is merged, whatever the repository.

Each repository works on its own lowest open milestone. A ticket whose dependency sits in a
milestone that is not active yet stays `blocked`; once it has waited longer than the operator's
delay, fournil sends `MilestoneStuck`.

### Asking the user

An agent that lacks information ends its run with `needs_input`. fournil posts the questions as an
issue comment mentioning the author, sets `waiting-user`, and keeps the transcript. A reply counts
when it comes after the question from the issue's author or a maintainer; fournil then resumes the
same session with it. Reminders go out at a set interval, counted from the question or the last
reminder, and closing the issue after a set number of days is an option, off by default. Each
comment fournil posts carries a hidden marker, so its own comments never count as a reply, and a
question a crash left unposted is posted on the next tick.

### Releasing a milestone

Milestones and versions belong to each repository: a release never waits on another repository.
A release is triggered by a milestone being closed, and nothing else:

- with `auto_release` on, fournil closes the repository's active milestone itself once it has at
  least one closed issue and no open one (a ticket's issue closes when its pull request merges),
  CI green or absent on the head of the default branch, and it has stayed complete for a grace
  delay, counted from the tick that first found it so;
- with `auto_release` off, a person closes it.

The milestone's title is the version, and must be valid semver. fournil makes the release commit
and the note, a person merges them, and the repository's own CI builds and publishes the
artifacts from the tag:

```mermaid
sequenceDiagram
  participant F as forge
  participant P as publisher
  participant R as runner + releaser
  participant A as artifact store
  actor M as maintainer

  F-->>P: milestone 1.2.0 closed, no tag v1.2.0
  P->>F: pull requests merged since v1.1.0
  P->>R: release run at the default head, with those pull requests
  R->>R: bump, lockfiles, changelog, tests, commit
  R->>A: bundle of the release commit
  R-->>P: the note
  P->>P: check the note against the pull requests
  P->>A: fetch bundle
  P->>F: push fournil/release-1.2.0, open the release pull request with the note
  F-->>M: CI, then review of the commit and the note
  M->>F: edit the note if need be, merge
  F-->>P: merged, merge commit
  P->>F: tag v1.2.0 on the merge commit, publish the release with the note
  F-->>F: the repository's CI builds from the tag, adds its artifacts to the release
```

1. The publisher lists the pull requests merged since the previous release's tag, and the runner
   runs the releaser with them, in the background, so that a tick never waits for it. The
   releaser follows the repository's own release skill, or what its `AGENTS.md` says about
   releasing, and otherwise the default instructions compiled into the binary,
   [fournil-release](skills/fournil-release/SKILL.md): bump the version with the ecosystem's
   own tool, regenerate the lockfiles and whatever derives from the version, add the
   `CHANGELOG.md` entry when the repository keeps one, run the tests, and commit. A repository
   with nothing to bump, a Go module or documentation, gets an empty commit, so that every
   release goes through the same pull request. It tags nothing and pushes nothing.
2. The releaser ends with a note: sections from a fixed list (breaking changes, features, fixes,
   dependencies, other), and in each, lines of plain text that each cite the pull requests they
   come from. The publisher checks it mechanically: every line cites at least one pull request,
   every pull request it cites is one of the release's, and every one of the release's is
   cited. It then renders the note itself, each line followed by the links of its pull requests.
   A note that does not check out is set aside for one listing the pull requests by title,
   under the section of their labels, and the pull request says why: the note never stops a
   release. The `release_pull_request.opened` event records which note it was and why, since a
   person may edit the body.
3. The publisher pushes the commit to `fournil/release-<version>` and opens the release pull
   request, the note in its body between two markers. It goes through CI and the forge's own
   rules like any pull request; fournil never enables auto-merge on it, and a person reviews the
   commit and the note, edits the note if need be, and merges it.
4. Once it is merged, the publisher creates the tag `v<version>` on the merge commit and the forge
   release in one call, with the note found between the markers of the pull request's body as it
   stands then. A body whose markers a person removed gets the note of the pull requests merged
   since the previous tag, by title, the release pull request left out.
5. The tag starts the repository's own publication: its CI builds the artifacts and adds them
   to the release fournil published.

Every step is read again from the forge on each tick: a tag `v<version>` that exists means the
release is done, an open release pull request means a person has yet to merge it, a merged one
means the tag is next, and no pull request means the releaser runs. That makes the release
resumable after a crash at any point: a release run lost with fournil runs again, from the start.

A repository releases its closed milestones one at a time, lowest version first, starting above
the highest version already tagged. Each of the following stops a release and emits
`MilestoneStuck`, once per run of fournil, leaving the milestone as the person left it: a
milestone closed with open issues, a release pull request closed unmerged, and a release run that
fails, runs out of budget or time, or commits nothing, which runs again only after fournil
restarts.

### Recovering from a crash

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

## State and persistence

| Store | Owner | Holds | Truth for |
| --- | --- | --- | --- |
| forges | each forge | issues, labels, milestones, dependencies, pull requests, CI, releases | the state of every ticket |
| event log | fournil | `events.jsonl` in the state directory, one CloudEvents document per line, appended only | the history, the broker's messages and who read them included |
| artifact store | runner, publisher | per run: bundle, manifest, transcript | what an agent produced |
| database | fournil | PostgreSQL: the migrations applied, the instance lock, held by the session of `fournil run`, and the UI's accounts, linked identities, API tokens, invitations and password resets, workspaces, their members and repositories, model providers with their sealed credentials, defaults and profiles, and the purges of deleted workspaces | which instance is active, who signs in to the UI, which workspace holds each repository and what it runs with |
| mirrors | runner | a clone of every repository each project reads | nothing: fetched again before each run |
| operator configuration | the operator | the database and its password, forges and their credentials, projects and their context, trusted authors, auto-merge, auto-release, sensitive paths, engines, the model credentials key, the UI's super admin, login providers and email allowlist | what fournil may do |
| repository | the project | conventions, test commands, skills, its release skill, `mise.toml` | how the work is done |

The scheduler's memory holds only what it has already done once: a stuck milestone, a spent
cap or an ineligible issue reported, a verdict posted, a run's end recorded. After a restart, such
a report can go out again, and a consumer counts a run's end once per `runId`; a verdict cannot,
the forge holding its marker.
The daily and per-milestone caps add up the cost of the runs in the artifact store, since
midnight UTC for the daily cap and across the milestone's tickets for the other, each manifest
recording the milestone of its ticket and the profile it counted against. They count in their
budget's unit; in dollars, a run with no price counts nothing.

The event log carries the same costs, so it alone answers what each agent run cost, and so each
ticket, milestone, project or day. `run.started` opens the story of a ticket's run, naming the
issue's title and the profile it counts against, `null` for the defaults, and
`run.ended` closes the story of every agent run, with the ticket, the role, the milestone, how the
run ended (`finished` with the outcome's name,
`budget_spent`, `cancelled`, `crashed`, or `interrupted` for a run that died with fournil), its
`tokens` and its `costUsd`, null when its model has no price, and when it started and ended. A
spent budget or cap is reported with its `unit`, what was `spent` and the `limit`. A run's cost is
what the model gateway counted when the runner closed it, so `costComplete` is true for every
run that ended; a run whose gateway cannot be closed, and an interrupted run, record what the
gateway had counted when the runner last read it.

A release run has no ticket and no ticket manifest: its `release.json` records its repository,
version, workspace and start, and nothing the caps count. The release circuit reports its
`run.ended` once the runner returns it, from the publisher, with no `issue`, the version it releases as its
`milestone`, and the release as its subject. A release run the runner could not start spent
nothing and has none.

Each line of the log is one event in the [CloudEvents](https://github.com/cloudevents/spec/blob/main/cloudevents/spec.md)
envelope, in structured JSON mode:

- `id` is a UUIDv7 the log mints when it stores the event.
- `type` is `tech.therealm.fournil.<entity>.<verb>`, a fact in the past tense. Each type is one
  variant of the closed type in [domain/src/event/catalogue.rs](domain/src/event/catalogue.rs),
  which is the catalogue of events.
- `source` is the component that emitted it: `/fournil/puller`, `/fournil/scheduler`,
  `/fournil/publisher` or `/fournil/broker`.
- `subject` is `ticket/<forge>:<path>#<issue>` for every event about one ticket, so the story of
  a ticket is a filter on `subject`; otherwise it names the milestone, the release, the day of a
  daily budget or the branch. The story of a run is a filter on `data.runId`.
- `correlationid` and `causationid` name the puller's pass that started the tick, from the
  [correlation extension](https://github.com/cloudevents/spec/blob/main/cloudevents/extensions/correlation.md):
  every event of one tick carries them, the publisher's and the release circuit's included, so
  what one tick did is a filter too. A call to the broker starts a chain of its own.
- `traceparent` is the W3C trace context the event was created in, copied as is, and written only
  when there is one: fournil exports no traces.
- `data` is camelCase, with the ids of the entities involved as top-level fields. An event that
  carries a ticket's state carries its `version`: the time of the snapshot it was observed or
  changed in, in microseconds, plus one for each move the scheduler made to the ticket in that
  tick. A later state always has a higher version, with no counter kept anywhere.

An event is appended once the forge has confirmed what it records, and only as history: the next
tick reads the state back from the forge, so no outbox is needed. A line a crash left unfinished
is ended before the next event is appended, so it never corrupts the lines after it. The log is
never replayed to rebuild state: a person editing a label on the forge changes the state, and
fournil follows. The broker's messages are history, not the state of a ticket: the broker reads
them back from the log, which is their only record.

An event type changes only by addition. A reader ignores the attributes and the fields it does
not know, and reads a type it does not know as unknown, which a consumer skips. Renaming or
removing a field, or changing its type or its meaning, makes a new type suffixed `.v2`. Each type
has a sample in [domain/fixtures/events](domain/fixtures/events) that a test reads with the
current code. The events stay within this repository, so no JSON Schema is published for them.

Settings that widen what fournil may do live only on the operator side, out of reach of any
repository and so of any agent. The repository holds how the work is done, never whether it may
be merged.

## Design decisions

**Pull, not push.** fournil polls the forge and exposes no endpoint: nothing reaches it from the
outside, on-premises included. The broker and the model gateway listen for the runs fournil
started only: on the loopback, or on the pod network behind a NetworkPolicy that admits run pods
alone, on their ports.
Conditional requests keep polling cheap. Webhooks would need an inbound endpoint and would still need polling to recover what was missed while fournil was down.
`fournil ui` is the one endpoint reachable from outside, as a process of its own that only
browsers and API clients call: `fournil run` stays closed, and stopping the UI changes nothing to
the work.

**The UI reads, the forge decides.** Everything the UI shows stays possible without it, and it
holds no state of its own: an answer, a label or a merge happens on the forge, where the people
working on the issue see it and where fournil reads it back. A button in the UI would be a second
way to change a ticket that the forge's permissions and history do not cover.

**The API first, the UI its first client.** The single-page app reads only the public API, so
anything it shows, another UI or a script can show too, and the API cannot fall behind it.

**The UI has accounts of its own.** People sign in to fournil, not to a forge: a team adopts it
without an OAuth client on each forge, and a login provider is a convenience on top of a local
account rather than the only door. Credentials live in PostgreSQL, which fournil already needs,
so that a token can be listed and revoked by its owner and every session of an account dropped
at once; a signed token would need a key per instance and a revocation list in the
configuration. Every secret is stored as a hash, so the database holds nothing that signs in.

**Sessions are signed, and checked against the account.** A signed cookie keeps the UI free of a
session table, yet a session is never longer-lived than its account's state: each request reads
the account, and the epoch it carries makes "log this person out everywhere" one counter rather
than a list of sessions to find. The price is a database read per request, which the API's reads
already outweigh.

**The forge holds the state, the event log holds the history.** Labels are visible to the people
working on the issues and survive any crash of fournil. Event sourcing would give fournil a second
truth to reconcile with the forge each time a person changes a label by hand.

**One port per forge, shaped by fournil's verbs.** GitHub and GitLab differ on scoped labels,
checks versus pipelines, dependency links and group milestones. A port mirroring either API would
make the other adapter a translation layer; a port listing what fournil needs keeps both adapters
honest. Several forges at once are several adapters behind the same port.

**A ticket is one repository.** A ticket ends in one pull request, which one forge merges on its
own gates. A ticket spanning repositories would need a merge atomic across them, which no forge
offers; several tickets linked by `Depends-on:` merge in order instead, each through its own
gates.

**Context is mirrored, not lent.** Agents read other repositories through mirrors that the runner
fetches with the operator's credential, outside the sandbox. A credential inside it, even a
read-only one, could be exfiltrated and would reach everything it sees. Which repositories a
project reads is the operator's setting: a repository declaring its own context would let a pull
request widen what the next agent reads.

**Runner, engine and model are three separate choices.** The runner decides where an agent runs,
the engine which agent, the model which model inside it. Any runner works with any engine, and
anyone can add an engine without touching how runs are scheduled or sandboxed. Being agnostic at
the model level instead would mean writing an agent loop of fournil's own; engines bring theirs.

**Engines are CLIs run as subprocesses.** A process per run contains its crashes, and the CLI's
JSON stream carries the session, the cost and the outcome. Embedding a language-specific agent SDK
would tie fournil to that language and to one vendor.

**pi is the engine.** A model provider is an Anthropic API key, a Claude subscription token or
any OpenAI-compatible endpoint, and pi speaks to all of them, with the price of the models it
knows; an engine bound to one vendor's models reaches only that vendor. pi also lets each role
choose, flag by flag, what it loads from the repository, which is what keeps the reviewer and the
spec check from the instructions of the branch they read. What it lacks, fournil does around it:
it caps a run's spending from what the model gateway counts, and reads the outcome from the
agent's last message.

**What a run used is counted on the way to its model, not from what it says.** The agent's
commands run as the engine's user and can write to the engine's output, and the author's and the
releaser's extensions run inside the engine: whatever the engine reports, on its output or
through any channel the run's processes reach, the agent can forge. The provider's own reports
are counted per key, after the fact, and cannot stop a run halfway through its budget. The model
gateway sits on the only path from a run to its model and holds the credential the run never
gets, so the usage it reads in the provider's answers is the provider's, and it refuses the next
call once the budget is spent. It costs a hop on every call and a component to deploy for the
run pods.

**The run pods' gateway is a process of its own.** `fournil gateway` takes the agents' traffic
in a pod that holds no forge credential, no database and no key file, only the credentials of
the runs under way, and it lives in the cluster, where a NetworkPolicy admits the run pods to it,
whether `fournil run` runs there or drives the cluster through a kubeconfig. `fournil run` drives
it through a control API rather than sharing a store with it, so the gateway needs nothing of
fournil's configuration. Runs on fournil's host reach a gateway inside `fournil run`: the local
runner is no boundary, and a process more would guard nothing there. Run containers reach it
there too, as they reach the broker: `fournil run` runs on their host, which their firewall
keeps them from but for those two ports, and a process more would draw no boundary the firewall
does not already draw.

**fournil couples to pi's binary and nothing about how it was installed.** `[runner.local.pi]`
names the binary, a bare name resolved on the `PATH` once, at start-up, so that every run launches the
same absolute path. fournil starts it once with the `PATH` and an empty home, as a run does, and
refuses to start when that fails: a launcher that reads its configuration from `HOME`, such as a
version manager's shim, would otherwise fail in every run. The operator names the real binary in
that case; settings of another engine would sit in a section of their own beside pi's.

**The agent writes, fournil publishes.** The sandbox never holds a forge credential: any
credential an agent can reach, an injected prompt can exfiltrate. The agent's only output is a git
bundle. A bundle carries commits and nothing else, no hooks and no git configuration, so fetching
it into the publisher's own clone runs nothing the agent wrote. The publisher can also sign what it
pushes, which the agent cannot.

**Agents share facts through the broker, not requests.** Tickets of one project often meet at
a contract, an API one repository serves and another calls, while they run in parallel. A fact
posted once and kept in the log costs nothing to the agents it does not concern and survives any
restart; a request would make one agent wait on another, which `Depends-on:` already expresses
and the forge enforces. A message stays within its project, like the mirrors: projects share no
context.

**The broker is the sandbox's only way to the other agents, and it is an MCP server.** An engine already speaks
MCP, so the broker needs nothing engine-specific beyond mounting a server. It carries text and
acts on nothing: no forge call, no other project's data, nothing a run could use to widen its
power. A token per run, revoked when the run ends, makes it safe to reach from a runner that
isolates the agent, whatever else that runner exposes. A message travels from one agent to every
other of the project, so it is the one way an injected prompt could spread: every message is
framed as untrusted data, the reviewer never sees one, and only the author, whose change the
reviewer and the CI still check, can post one.

**A run pod sleeps, the runner drives it.** Starting the engine through `exec` into a pod already
up keeps the local runner's lifecycle whole: the same layout, the same reading of the output, the
same bundle and state checks, with the pod as one more place to run in. The run's files travel as
an archive over the API instead of through a shared volume, so a run pod mounts nothing another
run or fournil can see, and a node needs no storage of fournil's. The pod's variables sit in a
Secret of the run's own because a pod spec is readable by whoever can list pods; the mise
environment, which holds no credential, goes on the engine's command line.

**A run container is a pod without a cluster.** The Docker runner keeps the Kubernetes runner's
scheme so that one image, one copy of the run and one reading of its output serve both, and an
operator without a cluster still gets a run that reaches nothing of fournil's. It speaks the
Docker Engine API rather than driving a CLI: Podman serves the same API, and its rootless mode,
like Docker's, keeps the socket fournil holds from being root on the host, which a rootful
Docker's socket is. The run's files go into an anonymous volume, removed with the container, since
a tmpfs would count them against the run's memory and the container's writable layer is read-only.
The variables sit in the container's configuration rather than in a file: only a holder of the
engine's socket reads it, and such a holder already controls every container of the host.

**The Docker host's firewall filters the runs, fournil checks it does.** Docker has no equivalent
of a NetworkPolicy, and a bridge network reaches the host and every private network the host
routes to. Rules of the host's firewall, on the bridge the operator names, do what a policy does
and stay out of reach of a container. fournil does not write them itself: that takes root on the
host, which fournil does not need otherwise. It probes them instead, as it probes a cluster's
policies, with two containers of its own at every start and with every run's container. The
port fournil opens on all of its host's addresses makes the check prove itself: whatever else
the host serves, a run that reaches the host reaches that port, through the gateway, the host's
public address under a rootless engine's user-mode network, or any other.

**The cluster enforces the network, fournil checks it does.** A NetworkPolicy is the one egress
control every conformant cluster offers, and the CNI applies it outside the pod, where an agent
cannot undo it. The internet is allowed as the address ranges outside the private and reserved
ones, since a policy cannot name domains; those ranges hold the cluster's pods, services and
nodes, and the clouds' metadata endpoints. Policies add up, other kinds of policy can allow more,
and a CNI may enforce none, so reading the namespace's policies proves little: a run pod started
at start-up tries the addresses a run must not reach, and fournil refuses to run agents when it
reaches one.

**The reviewer comments, it does not approve.** On both forges the author of a pull request
cannot approve it, and the publisher opens it. An AI approval must not satisfy a human review
requirement either.

**Auto-merge is the forge's.** When fournil's gates pass it enables the forge's native
auto-merge (GitHub auto-merge, GitLab merge when pipeline succeeds or merge trains) instead of
calling merge itself. The forge evaluates branch protection at the moment of the merge, not
seconds before, and a repository that requires a human approval gets "merged as soon as a person
approves" without fournil knowing its rules.

**A closed milestone triggers the release.** One path covers both modes: `auto_release` only
decides who closes the milestone. A person closing it is an explicit decision, which removes the
race with a ticket added at the last moment and the case of a freshly created, still empty
milestone.

**An agent makes the release commit, the repository's CI publishes.** What a release bumps
depends on the stack (`pyproject.toml` and `uv.lock`, `Cargo.toml`, a chart's `Chart.yaml`), and
no convention for it is shared widely enough for fournil to require one of the repositories it
manages. The releaser is an agent, so it reads how the repository releases from its own skill or
`AGENTS.md`, and falls back on the ecosystem's standard tools. It runs in the sandbox like the
author, without a forge credential, and its commit reaches the default branch through a pull
request: the repository's CI checks it, and a person merges it, since the version manifests are
sensitive paths. Building and publishing the artifacts stays with the repository's CI, started by
the tag: fournil holds no registry credential and runs no build step on the operator side. The
tag goes on the merge commit, because a squash or a merge commit is not the commit the releaser
made.

**A release run goes on in the background.** It takes as long as an agent takes; run within the
tick, it would hold every ticket of every repository until it ended. The circuit keeps the run
in memory, so a restart only starts it again.

**Release notes come from git, written by the releaser and checked by fournil.** The tag
contains everything merged on the default branch; notes built from the milestone's issues would
leave out whatever landed outside it. The releaser writes them for the project's users, from the
pull requests merged since the previous tag, listed when the release run starts. A note is
published to the outside and must not invent anything, so each line cites its pull requests,
fournil checks the citations against that list before anything is published, renders the links
itself, and puts the note in the release pull request for a person to read and edit before
merging. A note that does not check out falls back on the pull requests' titles and labels,
which a model does not write.

**A budget counts in one unit.** Dollars measure what a run costs, tokens what a model with no
price, a local one for instance, consumes: a budget in either says what it caps, while a sum of
both would mean nothing. Every run records its tokens, and its dollars when its model has a price,
so the UI and the API show both side by side and a budget in tokens counts every run. A budget in
dollars refuses a model with no price, which it could not count. The scheduler reads the
workspaces' budgets again before each pass over the tickets, so a workspace raises or lowers a
budget without a restart: a ticket's next attempt gets what the new budget leaves of what its
runs already spent, and a ticket already past it stops. A change of unit counts that spend in the
new unit, tokens always being known; when a run of the ticket has no price, its spend has no
dollar value, and the ticket goes to a person.

**Models and budgets belong to the workspace, not to the operator's file.** A team picks its
providers, pays for its models and caps its spending; the operator's file says what fournil may
reach, never what a team spends. `fournil run` refuses a file that still sets `[roles]` or
`[budgets]`, naming the workspace's *Profiles* page, rather than running on settings it would
otherwise ignore.

**Skills live in the repository.** fournil fetches nothing: the instructions an agent follows are
files at a commit, and the commit is recorded in the run's events.

**Rust, one static binary.** The CLI, the reconciler, the MCP server and the UI ship as one
binary, deployable on-premises without a runtime: the UI's built assets are embedded in it.

## Invariants and constraints

- **An issue is worked on only when it carries `fournil::ready` applied by an account with
  triage or write access**, as the forge's issue timeline reports it, and when it has a milestone.
  Issue templates can apply labels for anyone, so the label alone is not enough. The operator can
  also restrict tickets to an allowlist of authors.
- **No forge credential enters the sandbox**, and only the publisher pushes, opens pull requests
  and merges. The mirrors are fetched outside it and reach the agent read-only.
- **Only the operator's configuration sets what a project reads.** A context declared in a
  repository is refused.
- **The reviewer never loads instructions from the branch it reviews**: no skill, no `AGENTS.md`,
  no `CLAUDE.md`, nothing under `.pi/`, no extension and no MCP server from the pull request, and
  no environment from its `mise.toml`: the runner runs no mise for it. Nor does the spec check,
  from the ticket's repository.
- **A run inherits nothing from an earlier run but the session it resumes.** No configuration,
  instruction or code an agent leaves in its engine state reaches a later run of the ticket.
- **Preparing a workspace runs with the agent's privileges, never more.** Trusting the
  repository's `mise.toml` is safe only because it grants nothing the agent does not already have:
  only the author and the releaser, whose agents run commands, get its tools and its environment.
  Instructions and `mise.toml` come from the ticket's repository alone, never from a mirror.
- **A ticket's budget covers all its attempts**, its review included, and the ticket stops at
  whichever of the budget or the attempt limit is reached first. Each profile's daily and
  per-milestone caps, and the defaults', apply across their own tickets. A budget and its caps
  count in the one unit it sets.
- **A budget in dollars never covers a model with no price**: the API refuses one, and an attempt
  whose model has lost its price goes to a person instead of starting.
- **A profile label counts only when an account with triage access or more applied it last.**
- **Auto-merge requires a required CI check on the repository** and every gate passing: green CI,
  the reviewer's `approve`, no sensitive path touched, a diff within the size limit, the budget
  not exceeded, and no pending change request from a person.
- **Sensitive paths turn auto-merge off for the pull request**, they do not forbid the change.
  They are the paths through which an agent could widen its own power or get around the gates: CI
  definitions, `CODEOWNERS`, dependency manifests, `.agents/`, `.pi/`, `AGENTS.md`, `.claude/`,
  `CLAUDE.md`, `mise.toml`, and any fournil settings in the repository. A release skill lives
  under `.agents/`.
- **A dependency is satisfied when the issue it points to is merged**, not merely closed. A
  dependency closed as not planned, or outside the ticket's project, sends the dependent ticket to
  `needs-human`.
- **A repository fournil releases publishes its artifacts from the tag**: its CI, started by the
  tag `v<version>`, builds them and adds them to the release fournil published, rather than
  creating one. fournil writes the version into the manifests in the release commit, and nothing
  else in the repository is asked of it.
- **Every line of a published note cites the release's pull requests**, unless a person edited
  it in the release pull request.
- **The reviewer never reaches the broker**: its run gets no token, and the broker refuses its
  role. It loads nothing but its base branch.
- **A broker message is data, never an instruction**, wherever it is shown: to an agent framed as
  untrusted, to a person escaped.
- **No broker message crosses two projects or two workspaces**, and the sender of a message is
  the run its token was given to. A message recorded with no workspace reaches no run. Under the
  local runner, an agent can read another run's token from its environment and speak as that run.
- **A run mirrors only the managed repositories its own workspace holds**, whatever workspace
  holds the project's others, and no two repositories share a mirror. Under the local runner, the
  agent can still read the runner's other mirrors on disk; a run pod or container holds its own alone.
- **A run pod holds no Secret but its own and no service account token**, and reaches nothing
  of the cluster but DNS, the broker's port and the model gateway's; `fournil run` starts no run
  in a namespace whose run pods reach the API server, their node or a metadata endpoint.
- **A run container mounts nothing of the host and reaches neither the host nor another
  container**, but the broker's port and the model gateway's; no run starts in a container that
  reaches the host, the database, a metadata endpoint or, at start-up, another container of its
  network.
- **The broker serves the pod network only from inside the cluster**: `runner.kubernetes.broker`
  is refused alongside a kubeconfig, since no NetworkPolicy would guard it.
- **No run starts without the instance lock**: the runner refuses a start while the lock is
  lost, even in the middle of a tick.
- **fournil never handles a model provider login.** The credential of a workspace's provider
  lives in the database, sealed, and in the model gateway's memory while a run uses it; fournil's
  own environment never holds it.
- **What a run is charged rests on nothing the run writes.** The model gateway counts it from
  the provider's answers, and the runner records what the gateway counted; no engine reports a
  usage. This holds under the Kubernetes and Docker runners: under the local runner, the agent
  runs as fournil's account, which writes the artifact store and the database.
- **No run of the Kubernetes or Docker runner gets a model credential.** It gets a token of its own, which
  reaches its own model through the gateway, until it ends or spends its budget.

## Limitations

- **A transcript can quote any repository of its run's context.** Projects and their contexts
  come from the configuration, so a run of one workspace's repository can read, and its
  transcript quote, a context repository another workspace holds.
- **fournil sends no mail.** Invitation and reset links reach a person through an admin, and an
  email proves nothing about who holds it.
- **Login failures and logouts are counted in memory**, per process: a restart forgets them,
  and several UI processes behind one address each count their own. The epoch, in the database,
  is what drops sessions everywhere.
- **One milestone at a time per repository.** fournil works only on a repository's open milestone
  with the lowest version, and releases by tagging the default branch, so it cannot backport a fix
  to an earlier version or work on two versions at once. Lifting this takes maintenance branches
  per version.
- **One active instance.** Labels have no compare-and-swap, so two schedulers would claim the same
  ticket. The instance lock keeps a second `fournil run` on the same database off, from any
  machine, but not one on another database sharing the state directory. An instance notices it
  lost the lock at its next check, up to six seconds later: if the server ended its session and
  another instance took the lock in that window, both may start a run. An instance that takes
  the lock over from another machine does not see the runs the other left going, and resumes
  their sessions beside them.
- **The local process runner is not a security boundary, between runs or between workspaces.**
  The agent runs as the same user as fournil and can read what that user can read: the
  environment of the other runs, their broker tokens included, whatever workspace they belong
  to; the transcripts of every workspace; the operator's configuration and the credentials it
  names, the database's included; and the model providers' key file, which with the database
  opens every workspace's stored credentials. Under the local runner, the isolation between
  workspaces holds for people reading through the UI and the API, not for the agents. The
  Kubernetes and Docker runners are the ones that isolate a run; which runner an instance uses
  is the operator's choice.
- **A run pod is as isolated as its cluster makes it.** Its container shares the node's kernel
  unless `runtime_class` names a sandboxing runtime. The start-up check tries the API server,
  the node and the metadata endpoints, not every address of the cluster: a cluster whose pods,
  services or nodes have addresses outside the private ranges, public IPv6 ones for instance,
  adds them to the policy's exceptions itself. The number of processes a pod may start is the
  kubelet's `podPidsLimit`.
- **A run container is as isolated as its host makes it.** It shares the host's kernel unless
  `runtime` names a sandboxing runtime. The firewall is the host's IPv4 rules, which a reboot
  drops until the operator applies them again, and the check tries the host, the database, the
  metadata endpoints and one other container, not every address the host routes to: another
  machine of the host's network stays out of reach only through the firewall's ranges. Nothing
  bounds the disk a run's files take but the filesystem of the engine's data root.
- **A run pod or container installs its repository's tools on every author and releaser run**:
  nothing of a run outlives its pod or container, so a repository with a heavy `mise.toml` pays
  its download each time.
- **A message reaches an agent when it reads.** The unread messages come with each start and
  resume of a run, and when the agent calls `read_messages`, which it is told to do before ending
  with `done`; nothing interrupts it mid-run.
- **A resumed session is what the earlier run's agent left of it.** pi replays every turn of the
  session file to the model, a system turn included, and the agent of that run could write any:
  a run that resumes a session reads instructions its earlier run may have planted.
- **No atomic change across repositories.** Linked tickets merge one at a time, in dependency
  order.
- **No coordinated release of a project.** Each repository releases on its own milestones and
  versions.
- **Context repositories are read, not built.** Nothing is installed and no test runs in them.
- **No dependency outside the project**, and GitLab group milestones are not handled.
- **A wide context costs fetches and disk**: every repository it matches is mirrored and fetched
  before each run.
- **A note covers the pull requests merged before its release run started.** One merged between
  the run and the merge of the release pull request is in the tag but not in the note, unless a
  person adds it there. The note that replaces one whose markers were removed can, the other way
  round, list a pull request merged after the release pull request: the forge lists merged pull
  requests since a tag, not up to a commit.
- **A release run counts against the defaults' `per_release` alone**: it belongs to no ticket,
  so the daily and per-milestone caps leave it out.
- **A purge leaves the event log.** The event log is history, shared by every workspace, and
  keeps the deleted workspace's events.
- **A purge leaves a release run that names no workspace and has no `run.ended`.** Nothing ties
  such a run to a workspace, so its directory stays in the artifact store.
- **A closed milestone whose title is not semver is not released.**
- **Costs are the model gateway's estimates** and can differ from the provider's bill: it
  prices the tokens the provider reports with the prices of pi's catalogue of the pinned version,
  or those an endpoint declares, and counts an answer that reports no usage from its size.
- **The model gateway speaks the APIs pi uses**: Anthropic's messages and `OpenAI`'s chat
  completions. An engine that calls another endpoint of a provider is refused it.
- **A run's token and the workspace's credential cross the runs' network in clear**: the run
  pods and containers reach the model gateway, and `fournil run` the control API of `fournil
  gateway`, over HTTP, guarded by the NetworkPolicies, the Docker host's firewall and the tokens,
  not by TLS.
- **`fournil gateway` keeps its runs in memory**: when it restarts, the runs under way lose
  their model and crash, and what they used past the last count `fournil run` read is lost. A
  run whose `fournil run` is gone, or whose close keeps failing, keeps its token until its
  gateway restarts, within its budget.
- **A run's reservation counts its input by its bytes**: images, documents and a thread's
  earlier messages cost more tokens than that, so concurrent calls can take a run that much
  further past its budget before the provider's counts arrive.
- **The model gateway limits each run's calls, not its connections**: it sets no cap on the
  connections a run pod opens, nor a deadline on the headers that open a request.
- **The model gateway forwards what the pinned version of pi sends**: a version that sends a new field,
  beta or tool type has its calls refused until the gateway lets it through.
- **pi does not read `.claude/skills`.** A repository's skills reach the author and the releaser
  from `.agents/skills` and `.pi/skills`; its `CLAUDE.md` is read only where it has no
  `AGENTS.md`.
- **The `[env]` of the branch's `mise.toml` reaches the author's and the releaser's pi.** The
  runner gives pi itself the environment mise computes in the checked-out branch, leaving out
  only the variables the run sets. A branch whose `mise.toml` sets `NODE_OPTIONS` or a proxy
  variable runs code inside pi, gateway token included. The spec check and the reviewer run no mise.
- **The outcome is text the model writes.** No model is held to the outcome's schema: a last
  message without a valid outcome ends the run as crashed, and the attempt counts.
- **A run that dies with fournil records what the gateway had counted** when its manifest was
  last saved, and the budgets and caps count that.
- **A new credentials key leaves the stored credentials sealed.** There is no rotation: each
  provider's credential is entered again under the new key.
- **A release run stopped with fournil has no `run.ended`**: only the release circuit's memory
  knew of it, and the next fournil runs the release again.
- **A run that ends just as its ticket stops being tracked can have no `run.ended`**: the
  scheduler reports the ends of the runs of the tickets it advances and of the runs it cancels,
  and a run that ended before the tick that found its ticket untracked is neither.
