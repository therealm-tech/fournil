---
title: Limitations
description: "What the design does not handle."
sidebar:
  order: 5
---

What the design does not handle, as it stands. Each limitation is a property of the system; the
pages it concerns explain the design it follows from.

- **A transcript can quote any repository of its run's context.** Projects and their contexts
  come from the configuration, so a run of one workspace's repository can read, and its
  transcript quote, a context repository another workspace holds.
- **Fournil sends no mail.** Invitation and reset links reach a person through an admin, and an
  email proves nothing about who holds it.
- **Login failures and logouts are counted in memory**, per process: a restart forgets them,
  and several UI processes behind one address each count their own. The epoch, in the database,
  is what drops sessions everywhere.
- **One milestone at a time per repository.** Fournil works only on a repository's open milestone
  with the lowest version, and releases by tagging the default branch, so it cannot backport a fix
  to an earlier version or work on two versions at once. Lifting this takes maintenance branches
  per version.
- **`fournil standalone` serves the web UI beside the engine's socket.** The UI listens in the
  process that holds the run tokens and credentials in the gateway's memory, the private key that
  opens every stored model credential and, in the Docker mode, the engine's socket: a flaw in the
  UI or its API that runs code reaches all of them, and the engine is root on the host with a
  rootful Docker. `fournil ui` as a process of its own holds the forge credentials, the public key
  and the configuration, but neither the engine, the runs' tokens nor the private key; it runs on
  the machine of `fournil standalone`, whose state directory it reads, so whoever takes that
  machine reaches the private key as well. Everything a person reaches goes through a session or an API token, and the listener
  is on the loopback unless `--listen` says otherwise.
- **One active instance.** Labels have no compare-and-swap, so two schedulers would claim the same
  ticket. The instance lock keeps a second `fournil standalone` on the same database off, from any
  machine, but not one on another database sharing the state directory. An instance notices it
  lost the lock at its next check, up to six seconds later: if the server ended its session and
  another instance took the lock in that window, both may start a run. An instance that takes
  the lock over from another machine does not see the runs the other left going, and resumes
  their sessions beside them.
- **A database role reaches its tables whole.** The UI's role reads and writes the rows of every
  workspace, and the scheduler's reads every workspace's sealed model credentials: what keeps one
  workspace from another's rows is the code of the component, not the database.
- **The schema is checked at start only.** A `fournil standalone` or `fournil ui` already running when a
  newer `fournil migrate` comes goes on with the schema it started on until it stops.
- **`fournil standalone` holds two roles.** It runs the web UI and the scheduler in one process,
  so it connects as both, and a takeover of its web UI reaches the scheduler's tables too.
- **`fournil migrate` holds every role's password.** It sets each role's password from the file
  the configuration names, so its job mounts all of them, beside the owner's.
- **The local process runner is not a security boundary, between runs or between workspaces.**
  The agent runs as the same user as Fournil and can read what that user can read: the
  environment of the other runs, their broker tokens included, whatever workspace they belong
  to; the transcripts of every workspace; the operator's configuration and the credentials it
  names, the database's included; and the model providers' private key, which with the database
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
  pods and containers reach the model gateway, and `fournil standalone` the control API of `fournil
  gateway`, over HTTP, guarded by the NetworkPolicies, the Docker host's firewall and the tokens,
  not by TLS.
- **`fournil gateway` keeps its runs in memory**: when it restarts, the runs under way lose
  their model and crash, and what they used past the last count `fournil standalone` read is lost. A
  run whose `fournil standalone` is gone, or whose close keeps failing, keeps its token until its
  gateway restarts, within its budget.
- **A run's reservation counts its input by its bytes**: images, documents and a thread's
  earlier messages cost more tokens than that, so concurrent calls can take a run that much
  further past its budget before the provider's counts arrive.
- **The model gateway limits each run's calls, not its connections**: it sets no cap on the
  connections a run pod opens, nor a deadline on the headers that open a request.
- **The model gateway forwards what the pinned version of pi sends**: a version that sends a new
  field, beta or tool type has its calls refused until the gateway lets it through.
- **pi does not read `.claude/skills`.** A repository's skills reach the author and the releaser
  from `.agents/skills` and `.pi/skills`; its `CLAUDE.md` is read only where it has no
  `AGENTS.md`.
- **The `[env]` of the branch's `mise.toml` reaches the author's and the releaser's pi.** The
  runner gives pi itself the environment mise computes in the checked-out branch, leaving out
  only the variables the run sets. A branch whose `mise.toml` sets `NODE_OPTIONS` or a proxy
  variable runs code inside pi, gateway token included. The spec check and the reviewer run no mise.
- **The outcome is text the model writes.** No model is held to the outcome's schema: a last
  message without a valid outcome ends the run as crashed, and the attempt counts.
- **A run that dies with Fournil records what the gateway had counted** when its manifest was
  last saved, and the budgets and caps count that.
- **A rotation keeps a leaked private key from nothing already copied.** Every credential a copy
  of the database holds opens with the key it was sealed to: only new credentials at each
  provider undo the leak.
- **The Docker Compose mode mounts every secret in PostgreSQL's container too**, the private key
  included.
- **A compromised `fournil ui` reads the credentials typed into it**, which it seals: only those
  already stored stay out of its reach.
- **The symmetric key of `legacy_key_file` still opens the copies of the database** taken before
  its credentials were sealed again: destroying the key, or those copies, ends that.
- **`allowed_hosts` matches names, not addresses.** A name an allowed domain resolves to an
  internal address, by a record someone else could create under a `*.` entry, is reached; and a
  host listed for one purpose serves the other, a GitLab instance as a model endpoint included.
- **A GitHub App is managed on GitHub by whoever owns it.** Removing a person from the
  workspace leaves them the owner of an app they created on their own account: they can still
  generate its keys, change its permissions or add a webhook there.
- **A forge connection is checked once an hour.** A token revoked at the forge serves nothing,
  but the UI shows the connection usable until its next check.
- **A release run stopped with Fournil has no `run.ended`**: only the release circuit's memory
  knew of it, and the next Fournil runs the release again.
- **A run that ends just as its ticket stops being tracked can have no `run.ended`**: the
  scheduler reports the ends of the runs of the tickets it advances and of the runs it cancels,
  and a run that ended before the tick that found its ticket untracked is neither.
