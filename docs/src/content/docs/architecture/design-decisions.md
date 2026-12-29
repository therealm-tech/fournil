---
title: Design decisions
description: "The choices a newcomer would question, and what each trades away."
sidebar:
  order: 10
---

The choices a newcomer would otherwise question, each with what it gains and what it gives up.

## Pull, not push

Fournil polls the forge and exposes no endpoint: nothing reaches it from the
outside, on-premises included. The broker and the model gateway listen for the runs Fournil
started only: on the loopback, or on the pod network behind a NetworkPolicy that admits run pods
alone, or on the run containers' network behind the host's firewall, on their ports.
Conditional requests keep polling cheap. Webhooks would need an inbound endpoint and would still need polling to recover what was missed while Fournil was down.
The web UI is the one endpoint reachable from outside, on a listener of its own that only
browsers and API clients call: the model gateway and the broker listen on the loopback or on the
runs' network alone. `fournil standalone` serves it inside the process that holds the credentials,
so a flaw in the UI is a flaw in that process; `fournil ui` serves it as a process of its own,
with no engine and no run to start, and stopping it changes nothing to the work.

## The UI reads, the forge decides

Everything the UI shows stays possible without it, and it
holds no state of its own: an answer, a label or a merge happens on the forge, where the people
working on the issue see it and where Fournil reads it back. A button in the UI would be a second
way to change a ticket that the forge's permissions and history do not cover.

Opening a ticket is the exception, and it stops short of a decision: the issue has no `fournil::*`
label, so nothing runs until someone with triage access on the forge has read it and set
`fournil::ready`. It goes through the API because an agent that files tickets would otherwise need a
forge credential on the person's machine, wider than what it is for.

## The API first, the UI its first client

The single-page app reads only the public API, so
anything it shows, another UI or a script can show too, and the API cannot fall behind it.

## The UI has accounts of its own

People sign in to Fournil, not to a forge: a team adopts it
without an OAuth client on each forge, and a login provider is a convenience on top of a local
account rather than the only door. Credentials live in PostgreSQL, which Fournil already needs,
so that a token can be listed and revoked by its owner and every session of an account dropped
at once; a signed token would need a key per instance and a revocation list in the
configuration. Every secret is stored as a hash, so the database holds nothing that signs in.

## Sessions are signed, and checked against the account

A signed cookie keeps the UI free of a
session table, yet a session is never longer-lived than its account's state: each request reads
the account, and the epoch it carries makes "log this person out everywhere" one counter rather
than a list of sessions to find. The price is a database read per request, which the API's reads
already outweigh. The same read looks the session up among those logged out of, the one list it
takes: far shorter than all the sessions, and emptied of the expired ones by later logouts.

## The UI's limits are counted in the database

A count in each replica's memory would multiply every limit by the number of replicas, and a restart
would empty it. The counts are rows instead, one for each attempt, so the window slides without a
job that resets it. An attempt takes an advisory lock on each of its counts, always in the same
order, reads them and adds itself in one transaction: a counter read and then written would let
logins that arrive together go past the limit. A refusal writes nothing, so a flood of refused logins
leaves no row.

What is counted is kept as a digest: the email field also receives what people type there by
mistake. PostgreSQL is already there, and a login's Argon2 work outweighs the few statements; a
store of its own for the counts would be one more service to run, and to lose.

## One command migrates, every component has a role of its own

A process that can alter the schema holds every table, so as long as each command migrated at
start, none could be given less than the owner's rights. `fournil migrate` is the only command
that connects as the owner, a job that runs once before the others and exits: the long-running
processes, which forges, browsers and runs talk to, hold a role granted only the tables their
component reads or writes, and a component taken over reaches those alone. A command that finds
the schema behind or ahead of its build refuses to start rather than migrating, since it lacks
the rights to.

The grants live in the code beside the queries, re-applied in full at every `fournil migrate`, so
a table a migration adds reaches no component until the change that uses it grants it, and a
privilege on a table granted by hand does not outlast the next upgrade; a role granted more, such
as creating objects in the schema, is refused rather than trimmed. The tests of each component reach
the database as its role, so a missing grant fails a test rather than a deployment.

`fournil migrate` creates the roles and sets their passwords from files, rather than leaving that
to SQL the operator writes: the three modes then deploy the same way, with a file per password
mounted where it is used, and changing a password is changing its file and running the command
again. It sends a verifier it computes itself, so the password never reaches the server's logs.
Role names span the server while grants are per database, so a role it creates carries its
database's name, and it refuses one that serves another. A PostgreSQL operator that manages the
roles itself keeps doing so: `fournil migrate` then only grants them.

## The forge holds the state, the event log holds the history

Labels are visible to the people
working on the issues and survive any crash of Fournil. Event sourcing would give Fournil a second
truth to reconcile with the forge each time a person changes a label by hand.

## The event log is a table

A component can move to a process of its own, on a machine that shares no volume with the others,
only if the log it appends to and reads is not a file. So the log lives in PostgreSQL, which Fournil
needs anyway, rather than in a message broker to operate beside it. `LISTEN/NOTIFY` only wakes the
readers: a notification is lost with the connection that listens, so what a reader has read rests on
its place in the table alone.

A sequence orders rows by when their number was drawn, not by when they commit: a reader could pass
a number still being committed and never come back to it. Appending one event at a time makes the
two orders the same, and costs a wait of one insert to writers that append a few events per tick. A
trigger does it, so no writer can leave it out.

The notifier takes an event before it posts it. The other way round, a database that can be read and
not written, such as a replica after a failover, would have it post the same alert again and again.

## The puller hands its passes over through the database

The puller and the scheduler run in loops of their own and share nothing but a table, even in one
process: a hand-over in memory would be a second path, and the one between two processes, seldom
used, would break unseen. The snapshot of a repository is replaced at each pass rather than queued: a scheduler that
falls behind needs the forges as they are, never the passes it missed.

The scheduler could act on a snapshot read before its own last change, since the two loops overlap.
It leaves out what such a pass read of a repository whole rather than ticket by ticket, because a step reads more than its
ticket: the concurrency limit counts the others of the repository. It goes no further than the
repository: with several pullers, each at its own pace, a tick on the pass of one would otherwise
throw away that of another, again and again. It costs the
passes that start before a tick on a snapshot ends, or less than two seconds after: one at most,
unless a tick or those two seconds outlast `timing.poll_interval`. A tick on no snapshot moves no
ticket, so it leaves no pass out.

## Quotas count for whoever created the workspace

Any account may create workspaces, so a quota for each workspace would be no limit: another
workspace would bring another quota. The one who created it is the one fact about a workspace its
members cannot change. The price is that a workspace's owners may be held back by another workspace
they do not see, when both have the same creator.

The runs are counted from the database's rows rather than in the scheduler's memory, so that neither
a restart nor another scheduler taking over forgets one. The runner does not time its runs: a run's time
would then be fixed when it starts, and a runner cut off from the database could not be told of an
exception.

## Pullers share the workspaces, schedulers take turns

A second puller is worth having for the time a pass takes and for the day the first one dies, so
the workspaces are divided between those alive. A puller keeps its workspaces from one pass to the
next rather than taking the next one due: it remembers what it last saw of each ticket, and would log
again what another already did. One row per puller says it is alive, rather than one per workspace: a
beat costs the same whatever it holds, and a puller lost loses everything at once. The division is by
number of workspaces, which is simple to predict and does not follow their size.

Two schedulers have nothing to share: a label has no compare-and-swap, and a budget is counted in one
place. The second waits instead of refusing to start, so that a replica in reserve takes over by itself: about
a second after the first stops or is killed, and some 20 seconds after its machine or its network
is lost, when the server ends its session.

A role started alone connects as its own database role, with its own grants. Grouped, the roles share
one process, and so one memory: a role each would keep nothing from anyone, and would cost the
operator a password more for each. They connect as the scheduler.

## The scheduler asks for runs through the database too

The runner needs the database for its manifests already, and a table says better than a list in its
memory which runs are going: the scheduler, the purger and the next instance all read the same rows. A
run asked for counts from its filing, so a slow start holds back neither the tick nor the other
tickets, and never has a ticket started twice.

A run starts from credentials: a git token for each repository it reads, and its gateway token. They
have to cross the table, so the whole specification is sealed, not the tokens alone: whoever writes to
the row could otherwise keep a token and change the URL it is sent to. The key pair is the runner's
own, apart from the workspaces' credentials and from the gateway's, and lives in memory as long as
the runner shares its process with the scheduler: a copy of the database opens nothing, and an
operator has no key more to keep.

The label of a ticket in `waiting-user` moves as soon as the run that answers is asked for, not once it
started: a run that asks another question would otherwise end under the label of the first one, and
nobody be told. When that run ends with no manifest, the last one of the ticket is the one that asked, so
the ticket goes back to its question by itself.

## The scheduler asks, and reads the answer later

The scheduler could call the publisher and wait. Two processes would then need an API between them,
with its authentication and its retries, and a push that hangs would hold back every ticket. A queue
in the database gives both processes a place they already share, a claim that dies with the
connection of who made it, and roles that say who may ask and who may only answer.

A step that waits is taken again from its start rather than resumed: nothing records how far it had
got, so nothing can disagree with the forge. The answers it already has are in the queue, and what it
does on its own before the last answer can be done twice.

The price is time: a step that asks for something ends at a later pass. A report therefore calls for a
pass early, and a step files together the commands that do not depend on one another. A failure calls
for none: a forge that is down would have the passes follow one another.

In one process the publisher goes through the same queue, for the reason the puller goes through the
database.

## The publisher opens the tickets the web UI asks for

The web UI is what browsers and scripts reach, so it holds no key that opens a forge credential. Giving
it one to open issues would put every workspace's repositories behind the component most exposed. The
publisher already writes to the forges, so the UI asks it, through a table, and waits for the answer: a
caller learns at once that a dependency is closed, instead of finding out later that no ticket came.

`fournil mcp` runs on the person's machine and calls the public API. The checks are then in one place,
and a script gets the same ones as an agent.

## What a run left is rows, not files

The manifests, the bundles and the transcripts are in PostgreSQL, which Fournil already needs,
rather than in a directory or an object store. A process then needs the database and nothing else to
show a run or resume its session, on any machine, and one backup holds the history and what it
speaks of. A role reads the tables it is granted: the web UI's never reads a bundle. The price is a
larger database: bundles are packed and transcripts are text, a few megabytes a run, and the store
refuses what would weigh on it. The `ArtifactStore` port leaves room for an object store.

Only the session's files are stored, not the engine's directory: an agent writes what it wants
there, and no configuration, instruction or code it plants may reach a later run.

## One port per forge, shaped by Fournil's verbs

GitHub and GitLab differ on scoped labels, checks versus pipelines, and dependency links. A port
mirroring either API would make the other adapter a translation layer; a port listing what Fournil
needs keeps both adapters honest. Several forge accounts at once are several adapters behind the same port.

## A ticket is one repository

A ticket ends in one pull request, which one forge merges on its
own gates. A ticket spanning repositories would need a merge atomic across them, which no forge
offers; several tickets linked by `Depends-on:` merge in order instead, each through its own
gates.

## Context is mirrored, not lent

Agents read other repositories through mirrors that the runner
fetches with the workspace's credential, outside the sandbox. A credential inside it, even a
read-only one, could be exfiltrated and would reach everything it sees. Which repositories an agent reads is the choice of
its workspace's owners and admins: a repository declaring its own context would let a pull request
widen what the next agent reads.

## A project bounds what an agent reads

A project is a set of repositories that work together: an agent reads those of its ticket's
projects, exchanges messages there, and a ticket depends on another there. One boundary for the
three is one thing to choose, and to check. A repository may be in several, since a shared library
belongs with each of the services that use it; a ticket then belongs to all of them, rather than to
one someone would have to pick on every issue.

A repository leaves a project only while no run is in progress on it. A run reads the mirrors, and
holds the broker's channels, that it started with, and cutting it off from them midway would leave
an agent without what its task rests on. Refusing, rather than cancelling the runs, leaves
the choice to whoever asked.

Every workspace has a default project, so that no repository is ever outside all of them, with an
agent that reads nothing but its own. A team that needs a single one never hears of projects: the
web UI names them from the second on.

## The forge says who may attach a repository

A team attaches its repositories with its own forge account, without asking the operator. Managing
one takes an account that administers it on the forge, so a workspace gets nothing that account
could not already do. Reading one as context takes only an account that reads it.

Every call about a repository, a fetch included, goes through the connection it is attached through,
and what is fetched is kept per workspace. One mirror shared by all would save disk, but would let a
workspace read what another's credential fetched.

A repository is named by its forge's address, `github.com:acme/shop`, not by a name someone picks:
two workspaces connected to the same instance then speak of the same repository, and only one can
manage it.

## Runner, engine and model are three separate choices

The runner decides where an agent runs,
the engine which agent, the model which model inside it. Any runner works with any engine, and
anyone can add an engine without touching how runs are scheduled or sandboxed. Being agnostic at
the model level instead would mean writing an agent loop of Fournil's own; engines bring theirs.

## Engines are CLIs run as subprocesses

A process per run contains its crashes, and the CLI's
JSON stream carries the session, the cost and the outcome. Embedding a language-specific agent SDK
would tie Fournil to that language and to one vendor.

## pi is the engine

A model provider is an Anthropic API key, a Claude subscription token or
any OpenAI-compatible endpoint, and pi speaks to all of them, with the price of the models it
knows; an engine bound to one vendor's models reaches only that vendor. pi also lets each role
choose, flag by flag, what it loads from the repository, which is what keeps the reviewer and the
spec check from the instructions of the branch they read. What it lacks, Fournil does around it:
it caps a run's spending from what the model gateway counts, and reads the outcome from the
agent's last message.

## What a run used is counted on the way to its model, not from what it says

The agent's commands run as the engine's user and can write to the engine's output: whatever the
engine reports, on its output or through any channel the run's processes reach, the agent can forge.
The provider's own reports are counted per key, after the fact, and cannot stop a run halfway
through its budget. The [model gateway](/architecture/model-gateway/) sits on the only path from a
run to its model and holds the credential the run never gets, so the usage it reads in the
provider's answers is the provider's, and it refuses the next call once the budget is spent. It
costs a hop on every call and a component to deploy for the run pods.

## Each component is a process of its own where the runs are isolated

What an agent reaches should hold as little as it can. The model gateway and the broker take the
agents' traffic, so they run apart from what opens the stored credentials: `fournil gateway` holds only
a key of its own, which opens the credentials of the runs in flight, and `fournil broker` no key at all.
The web UI, which people reach, holds the key that seals and none that opens. The Docker Compose and
Kubernetes modes run them all apart, each with its own secrets. In the standalone mode, the local
runner is no boundary, and more processes would guard nothing: `fournil standalone` runs everything.

The Docker Compose mode groups the puller, the scheduler and the publisher in `fournil controller`: no run
and no person reaches them, and all three hold the key to the stored credentials. In the Kubernetes mode, they
are three, so that each has the database role of its component, and as many replicas as it needs.

Under Compose, the model gateway, the broker and the runner share the host's network. The first two
listen on the gateway of the runs' network, an address of the host that the runs' firewall opens on two
ports, so that a run reaches no container; the runner looks for a way from a run to the host, which it
only sees from there. That gives them the host's network to call, which
[NetworkPolicies](/security/sandbox/#network) limit in the Kubernetes mode.

## The runner is the process that holds the least it can

Whoever starts containers or pods holds a powerful right: a Docker socket is close to root on its host. `fournil runner` puts that right in a
process that nothing calls, no agent reaches, and that has no key of a stored credential: taken over, it gives the git tokens of
the runs it claims, not the models nor the forges of the workspaces that run nothing. It takes its work from the database, as the
other components do, so nothing has to find it, and adding a runner is starting one.

A lease per run, rather than a lock per runner, lets several runners share the runs and one that dies
lose only its own. The scheduler judges the silence, on the database's clock, because it alone may ask
for the run that resumes the session. A runner that cannot renew stops first, at half that time, which leaves its
engines the time to stop before another agent works on the ticket.

A runner shares no volume with another: the mirrors are caches each makes for itself, and a session is in the
artifact store. Sharing them would tie the runners to one machine, or to a file system whose locks
cannot be trusted.

## The gateway's leases are in the database

Every run depends on the gateway for each of its calls, so an operator runs several replicas of it
and restarts any of them while runs go on. A lease in one replica's memory would tie a run to that
replica, and lose the run and its count with it. PostgreSQL is already there, and one conditional
`UPDATE` of a row is all a reservation takes, so the budget holds across replicas with no lock
service and no cache to keep right. It costs a few short transactions for each call, next to a model that answers in
seconds.

The database is also the channel between Fournil and the gateway: Fournil opens and closes leases, the
gateway counts in them, and neither calls the other. There is no control API to guard, no token of
its own to share, and a gateway that restarts misses nothing.

A lease holds no date it expires at. The runner already shows that it follows each run, and the
scheduler already judges its silence: the gateway judges that same sign with
the same patience. A date on the lease would be a second sign to renew, on a row
every call of the run locks, and could cut a run that goes well when that renewal alone fails.

The credential is in the lease because any replica must be able to forward any call. It is sealed
to the gateway's own key pair, not to the workspaces': a gateway taken over opens the credentials
of the runs in flight, not every credential of the instance, and a copy of the database opens
none.

## Fournil couples to pi's binary and nothing about how it was installed

`[runner.local.pi]`
names the binary, a bare name resolved on the `PATH` once, at start-up, so that every run launches the
same absolute path. Fournil starts it once with the `PATH` and an empty home, as a run does, and
refuses to start when that fails: a launcher that reads its configuration from `HOME`, such as a
version manager's shim, would otherwise fail in every run. The operator names the real binary in
that case; settings of another engine would sit in a section of their own beside pi's.

## The agent writes, Fournil publishes

The sandbox never holds a forge credential: any
credential an agent can reach, an injected prompt can exfiltrate. The agent's only output is a git
bundle. A bundle carries commits and nothing else, no hooks and no git configuration, so fetching
it into the publisher's own clone runs nothing the agent wrote. The publisher can also sign what it
pushes, which the agent cannot.

## Agents share facts through the broker, not requests

Tickets that share a project often meet at
a contract, an API one repository serves and another calls, while they run in parallel. A fact
posted once and kept in the log costs nothing to the agents it does not concern and survives any
restart; a request would make one agent wait on another, which `Depends-on:` already expresses
and the forge enforces. A message stays within the projects of the ticket that posts it, in one workspace.

## The broker is the sandbox's only way to the other agents, and it is an MCP server

An engine already speaks
MCP, so the broker needs nothing engine-specific beyond mounting a server. It carries text and
acts on nothing: no forge call, no data of a project the run's repository is not in, nothing a run could use to widen its
power. A token per run, which ends with it, makes it safe to reach from a runner that
isolates the agent, whatever else that runner exposes. A message travels from one agent to every
other whose ticket shares a project with it, so it is the one way an injected prompt could spread: every message is
framed as untrusted data, the reviewer never sees one, and only the author, whose change the
reviewer and the CI still check, can post one.

## The broker keeps its accesses and its messages in the database, and no session

A replica that remembered a run would make every other refuse it, so MCP's sessions, optional in the
protocol, are left out, and each call finds the run and the messages in PostgreSQL. The scheduler opens
the access, as it opens the run's lease, in the place that decides what a run may reach: the broker, which
the runs talk to, can then let no one in. A token holds as long as its run's row says the run goes on,
so nothing has to revoke it. A run left behind by a crash keeps its own until the scheduler, or the instance
that takes over from it, ends it. Views, rather than tables, are what the broker's role is granted: the
event log holds every workspace's history, of which the broker needs the messages of the runs in
flight.

## A run pod sleeps, the runner drives it

Starting the engine through `exec` into a pod already
up keeps the local runner's lifecycle whole: the same layout, the same reading of the output, the
same bundle and state checks, with the pod as one more place to run in. The run's files travel as
an archive over the API instead of through a shared volume, so a run pod mounts nothing another
run or Fournil can see, and a node needs no storage of Fournil's. The pod's variables sit in a
Secret of the run's own because a pod spec is readable by whoever can list pods.

## The agent's commands run apart from pi

What a repository runs, its tests and the packages they install, is code nobody at the operator's read,
and pi holds the run's tokens. In one container both are the same user, and `/proc` hands each process
the environment of the others. Two containers with two sets of processes leave the commands nothing to
read, and let a repository's tools come from an image that knows nothing of pi or Node.js.

pi has no way to run its commands elsewhere, but it lets its shell be named (`shellPath`). The shell it
gets is `fournil-tools`, a small static binary that passes each command to a server in the tools container
and prints what comes back, exit status included. The server is the same binary, copied into the tools
container by Fournil, so the image needs none of Fournil's and its libc does not matter. They talk over
a Unix socket in the volume that holds the workspace: a socket file is reached by who mounts it, where a
port would be open to the whole network namespace, and a command started through the container engine's
API would give pi's container a credential for it.

The server is not trusted: a command can kill it or take its place, and then answers for the commands of
its own run, which it could already influence. Nothing in Fournil reads a command's status, and pi's side
only prints bytes. A server that ends is started again, and the commands it was running end with it.

## The cluster enforces the network, Fournil checks it does

A NetworkPolicy is the one egress
control every conformant cluster offers, and the CNI applies it outside the pod, where an agent
cannot undo it. The internet is allowed as the address ranges outside the private and reserved
ones, since a policy cannot name domains; those ranges hold the cluster's pods, services and
nodes, and the clouds' metadata endpoints. Policies add up, other kinds of policy can allow more,
and a CNI may enforce none, so reading the namespace's policies proves little: a run pod started
at start-up tries the addresses a run must not reach, and Fournil refuses to run agents when it
reaches one.

## A run container is a pod without a cluster

The Docker runner keeps the Kubernetes runner's
scheme so that one image, one copy of the run and one reading of its output serve both, and an
operator without a cluster still gets a run that reaches nothing of Fournil's. It speaks the
Docker Engine API rather than driving a CLI: Podman serves the same API, and its rootless mode,
like Docker's, keeps the socket Fournil holds from being root on the host, which a rootful
Docker's socket is. The run's files go into an anonymous volume, removed with the container, since
a tmpfs would count them against the run's memory and the container's writable layer is read-only.
The variables sit in the container's configuration rather than in a file: only a holder of the
engine's socket reads it, and such a holder already controls every container of the host.

## The Docker host's firewall filters the runs, Fournil checks it does

Docker has no equivalent
of a NetworkPolicy, and a bridge network reaches the host and every private network the host
routes to. Rules of the host's firewall, on the bridge the operator names, do what a policy does
and stay out of reach of a container. Fournil does not write them itself: that takes root on the
host, which Fournil does not need otherwise. It probes them instead, as it probes a cluster's
policies, with two containers of its own at every start and with every run's container. The
port Fournil opens on all of its host's addresses makes the check prove itself: whatever else
the host serves, a run that reaches the host reaches that port, through the gateway, the host's
public address under a rootless engine's user-mode network, or any other.

## The reviewer comments, it does not approve

On both forges the author of a pull request
cannot approve it, and the publisher opens it. An AI approval must not satisfy a human review
requirement either.

## Auto-merge is the forge's

When Fournil's gates pass it enables the forge's native
auto-merge (GitHub auto-merge, GitLab merge when pipeline succeeds or merge trains) instead of
calling merge itself. The forge evaluates branch protection at the moment of the merge, not
seconds before, and a repository that requires a human approval gets "merged as soon as a person
approves" without Fournil knowing its rules.

## Sensitive paths belong to the workspace

Which files a person must merge depends on the team: one that generates its lockfiles would have
each pull request wait for nothing. The instance's list is therefore a starting point, copied when
the workspace is created rather than followed, so that an operator's edit never loosens, or
tightens, the gate of a team that did not ask. A repository's own sensitive paths win over the files
it allows: of two settings that disagree, the one that asks for a person holds.

## The label alone starts a ticket

A person who reads an issue and sets `fournil::ready` has decided it is worth doing, and that is
all Fournil waits for: a second condition, on how the team plans its issues, would leave a
labelled ticket waiting for a reason its label does not show. How a team groups its issues, and
when it ships what was merged, stay its own business.

## Tickets run by priority, then in the order they were labelled

A team that marks its urgent issues already has labels for it, so Fournil imposes none of its own:
each repository lists its priority labels, the most urgent first. They are an ordered list rather
than labels with a number each, since only their order means anything.

They count whoever applied them, unlike `fournil::ready` and the profile labels. A priority starts
nothing and spends nothing: it orders the tickets a maintainer set `ready`, and the labels often
come from an issue template or a triage bot.

Among equals, the time `fournil::ready` was last applied orders the queue. It is on the forge, so a
restart keeps the order, and a person changes it with the gesture they know: setting the label again
sends a ticket behind its equals. An issue's number would order the queue by when the need was
written down, not by when someone decided to work on it.

## A dependency is judged on its merge alone

A dependency still open leaves its dependents `blocked`, whether or not anyone started it:
Fournil does not guess that a dependency nobody labelled will never come, since a person can
label or merge it at any time. It says so instead, once the ticket has been blocked for
`timing.stuck_after`.

The delay counts from the date the forge gives the `fournil::blocked` label, so a restart does not
reset it and Fournil keeps no clock of its own. What the forge cannot hold is that the alert went
out: a comment would notify everyone following the issue, so the database records it. It is written
after the event, so a crash between the two sends the alert twice rather than never.

## A budget is an object of its own, in dollars

What a team caps is money, and often one amount for several profiles: a budget each profile owned
could not say that two of them share a day. A budget is therefore named, and picked by the defaults
and by any number of profiles. Picking none means no limit rather than a default amount: a model on
the team's own hardware costs nothing to cap, and a ceiling nobody chose would stop tickets for a
reason nobody set. Attempts are no part of it, since they bound a ticket whatever it costs.

Dollars are the only unit. Tokens of two models are not worth the same, so a budget in tokens caps
nothing a team can compare. Every run records its tokens, and its dollars when its model has a
price, so the UI and the API show both side by side, with a budget or without. A budget refuses a
model with no price, which it could not count.

The gateway holds each run to the budget it starts with, and the runs that share a day to that
day, which each call reserves in as it comes. Sharing the day out between runs in advance would hold
back tickets for money that nobody spends. The scheduler checks the day too, at each pass, before
it starts a run, and stops those going once it is spent. The scheduler reads the
workspaces' budgets again before each pass over the tickets, so a workspace raises or lowers a
budget without a restart: a ticket's next attempt gets what the new budget leaves of what its
runs already spent, and a ticket already past it stops. When a run of the ticket has no
price, its spend has no dollar value: put under a budget, the ticket goes to a person.

## Models and budgets belong to the workspace, not to the operator's file

A team picks its
providers, pays for its models and caps its spending; the operator's file says what Fournil may
reach, never what a team spends. `fournil standalone` refuses a file that still sets `[roles]` or
`[budgets]`, naming the workspace's *Profiles* page, rather than running on settings it would
otherwise ignore.

## Webhooks belong to the workspace

A workspace's messages quote its tickets, its agents' questions and its budgets: posted to a chat of the
operator's, they would show one team's work to everyone in that chat. Each workspace has its own
webhooks, and an event goes to those of the workspace it concerns alone.

A URL typed by a workspace admin is one Fournil's server calls, so it is held to the hosts of the chat it
names, which nobody inside the operator's network can serve, or to those the operator lists for webhooks.
That list is apart from the one of model providers and forges: Fournil picks the paths it calls
there, while a webhook's admin picks the whole URL.
Fournil posts a first message before it saves a URL, which catches a wrong one while the person who has
the right one is there.

## Credentials are sealed to a public key

The web UI seals a credential when a team adds it, and only the roles that use it open it: the
scheduler a model credential, to start a run, and a webhook's URL, to post to it; it, the puller and the publisher a forge
connection's, to reach the forge. Sealing to a public key gives each the key it needs: the UI's code, which
every signed-in person reaches, can replace a credential and is given no key that reads the stored
ones, and a copy of the database
whose credentials are all sealed to the public key opens with nothing short of the private key.

One key pair serves model credentials, forge credentials and webhook URLs. A second one for the forges would keep a puller or a
publisher from holding a key that opens model credentials, at the price of one more pair for every
operator to make, mount and rotate, whether or not their roles run apart. The database's grants
separate them instead: neither role reads a model provider's row, nor a webhook's
([Limitations](/security/limitations/)).

HPKE ([RFC 9180](https://www.rfc-editor.org/rfc/rfc9180)) is the standard for one message
sealed to a public key with associated data, which binds a credential to its row and base URL; a
libsodium sealed box takes none. Its suite here is X25519, at 128 bits of security, with
HKDF-SHA256 and AES-256-GCM. The [`hpke`](https://github.com/rozbb/rust-hpke) crate implements
it in pure Rust, tested against the RFC's vectors, on the RustCrypto primitives Fournil already
builds with: `aes-gcm`, `hkdf` and `sha2`, and `x25519-dalek`. The crate itself has had no paid
audit, and Cloudflare reviewed its composition; its primitives were audited on their own, in
earlier versions: the AEADs by
[NCC Group](https://www.nccgroup.com/research/public-report-rustcrypto-aesgcm-and-chacha20pluspoly1305-implementation-review/),
`curve25519-dalek` by [Quarkslab](https://blog.quarkslab.com/security-audit-of-dalek-libraries.html).
`aws-lc-rs` exposes no HPKE, and the HPKE of rustls serves Encrypted Client Hello from inside a
TLS provider. The keys are PEM files in the formats OpenSSL writes, so either tool makes them.

## Skills live in the repository

Fournil fetches nothing: the instructions an agent follows are
files at a commit, and the commit is recorded in the run's events.

## Rust, one static binary

The CLI, the reconciler and the UI ship as one
binary, deployable on-premises without a runtime: the UI's built assets are embedded in it.
