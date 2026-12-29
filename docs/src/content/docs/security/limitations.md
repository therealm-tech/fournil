---
title: Limitations
description: "What the design does not handle."
sidebar:
  order: 5
---

What the design does not handle, as it stands. Each limitation is a property of the system; the
pages it concerns explain the design it follows from.

- **A transcript can quote any repository of its run's context.** A run reads every repository
  that shares a project with its ticket's, as context included, and its transcript can quote them to every member who may
  read it, whatever that member's own rights on the forge.
- **Fournil sends no mail.** Invitation and reset links reach a person through an admin, and an
  email proves nothing about who holds it.
- **An open update stream outlives a logout by five minutes at most**: the session is checked again
  when the stream ends and the browser reconnects.
- **Nobody signs in while the database is away**, nor logs out: the login limits and the logouts are
  there, and a login the UI cannot count is refused.
- **Someone who floods the login page slows every login down.** A replica counts two logins at once,
  which keeps the rest of its connections for the people signed in, and those for one account take
  turns across the replicas. A login that waits ten seconds for one of its
  counts, held by another, is refused with a 503; the queue before it has no limit.
- **The login limits' digests can be guessed from a copy of the database**: an email or an address
  that failed to sign in is kept as a plain SHA-256, until logins counted after its window erase it.
- **`fournil standalone` serves the web UI beside every credential.** The UI listens in the
  process that holds the run tokens, the key that opens the credentials of the runs in flight, the private key that
  opens every stored credential and, with the Docker runner, the engine's socket: a flaw in the
  UI or its API that runs code reaches all of them. `fournil ui`, which the Docker Compose and Kubernetes
  modes run, holds the public key and the configuration,
  but neither the forge credentials, the engine, the runs' tokens nor the private key; run on
  another machine than the other components, it keeps whoever takes that machine away from them
  too. Everything a person reaches goes through a session or an API token.
- **The runner of the Docker Compose mode reaches every other service there.** Whoever holds the
  engine's socket reads the secrets of every container of that engine, rootless or not, the private key
  that opens the stored credentials and the owner's password included; with a rootful one, it is root on
  the host too. What keeps the secrets apart holds between the other services.
- **A run container has the account of Fournil's services**, with the Docker Compose mode, and no user
  namespace of its own: a run that escapes its container acts on the host as that account, which owns
  the files of the secrets. The directory that holds them, which root alone enters, keeps it from reading
  them there, but not from the services' processes, through which it may still read the secrets they
  mount. A sandboxing `runtime` is the wall
  against the escape itself.
- **Nothing limits what the services of the Docker Compose mode call.** The model gateway, the broker and
  the runner share the host's network: one taken over reaches the host's loopback, the machines around it
  and a cloud's metadata endpoint. The web UI and the controller reach all but the loopback. The host's
  other containers also reach the ports of the model gateway and the broker, where only a run's token
  opens anything.
- **One active instance.** Labels have no compare-and-swap, so two schedulers would claim the same
  ticket. The instance lock keeps a second scheduler on the same database waiting, on any
  machine. One on another database cannot share its state directory: on one machine, it waits for the first to
  stop; over a network file system, that depends on its file locks. An instance notices it
  lost the lock at its next check, up to six seconds later: if the server ended its session and
  another instance took the lock in that window, both may start a run. The runs another instance left going stay its runner's while it renews them.
- **A scheduler with no runner can take the lock.** `fournil scheduler` or `fournil controller` started
  beside `fournil standalone` waits for its turn, and gets it when `fournil standalone` restarts or loses
  the lock: without `runner.public_key_file`, no run starts until it stops itself. A warning in its logs says
  so.
- **A stopped runner keeps its mirrors.** Each runner erases those of the repositories no workspace
  attaches any more, a deleted workspace's included, within a minute, but one that never starts
  again erases none, nor the workspaces of the runs it was following when it was killed: erase the `runner`
  directory of its state directory.
- **A dead runner's run may go on for a while.** Its pod or container is removed by the next sweep of
  another runner, up to a minute and a half after the death, and its session may be resumed in the
  meantime: the first one can still call its model, within its budget, for up to 30 seconds after its
  runner last renewed it, but no runner reads its outcome. With no other runner, it goes on until one starts, or until the
  `deadline` of its pod or container.
- **A run cut off can write after its workspace is deleted.** What a runner that lost the database writes
  of its runs once it reaches it again can outlive the purge. It can also still write the manifest and the
  commits of a run the scheduler has already ended.
- **A run's git token reaches more than the run.** It is the connection's own token on GitLab or with a
  GitHub personal access token, and with a GitHub App a token of an hour for every repository of the
  installation, with all the app's permissions. No agent gets it, but a runner taken over holds those of
  the runs it claims, and can act on the forge with them without the publisher. Connect GitHub with an App
  rather than a personal access token.
- **The runner's role is believed about every run.** Whoever holds it can end the runs of every workspace,
  write a run's manifest and its commits, and read the transcripts and the bundles of all of them: what keeps
  one runner to its own runs is its code, not the database. It can write the approval of a reviewer that never
  ran, and so have its own commits merged where auto-merge is on: what Fournil merges still
  waits for the CI and stops at the sensitive paths, but a git token that may merge goes past both: only the
  forge's own rules, its protected branches and required checks, stand then. It can replace the session another run resumes. It can also set back what a
  run or a day has spent, which lifts their budgets, or close the lease of every run.
- **An outage of the database interrupts the runs.** A runner stops them after 15 seconds without an
  answer, and when the database is still away half a minute later, the session of a run in a container or a pod
  is lost whole. The local runner's is recorded as it goes, unless the run resumed one: that one stays as
  the run before left it.
- **A `runner.stop_grace` over ten seconds can have two agents on a ticket.** A runner cut off from the
  database begins to stop its runs 16 seconds after the last answer, and the scheduler has them resumed
  after 30.
- **A puller that reaches no forge keeps its workspaces.** It shows it is alive, so the others do not
  take them: their repositories stay unreachable until it is stopped.
- **A run that never starts is asked for without end**, and costs no attempt. A ticket that was answered
  then goes back and forth between `waiting-user` and `running`, which fills the issue's history, and
  only the logs tell why. One sent back to its author by a red CI, a conflict or a person goes
  through its publication again, and through CI unless it conflicts, with no review to pay for. A ticket in `running` keeps its slot
  meanwhile, so a repository that runs one ticket at a time starts no other.
- **Two workspaces whose starts hang hold back the others for ten minutes at a time**: each takes two
  of the four places. The workspaces take turns, so another waits for one start of each workspace
  before it, not for all their runs. One never served goes first, though: an account that creates
  workspaces without end, each with a run slow to start, holds back all those served before. A fetch that stalls fails after a minute, a TLS handshake after five,
  and only the logs tell.
- **A database role reaches its tables whole.** The UI's role reads and writes the rows of every
  workspace, and reads the titles of all their tickets, the transcripts of all their runs and the
  event log, their agents' messages and questions included; the scheduler's reads every workspace's
  sealed model credentials and sealed webhook URLs; it, the puller's and the publisher's read every workspace's sealed forge
  credentials; it and the puller's read the bodies and comments of the tracked issues. What keeps one workspace from another's rows is the code of the component, not the database.
- **The scheduler's role can start a run of its own.** It files the runs, so whoever holds it can seal
  one to the runner's public key, with tokens it already has, and a run costs what its lease allows.
  It cannot read those another filed, nor change where their tokens go.
- **Any role of the database can stop the factory.** PostgreSQL puts no privilege on advisory
  locks: a component taken over, the web UI's included, can keep the event log's lock while its
  connection lasts. Each append then fails after a few seconds instead of hanging, so the tickets
  still advance, slowly and with no history, while the broker refuses its messages, a run whose agent keeps calling it can be interrupted, no start of a run
  is logged, so a run that is over stays in the runs asked for, and no alert goes out. It can also wake the readers for nothing; it can
  neither read nor change an event its grants leave out. The queue of notifications is the
  server's: any role of any of its databases that fills it makes the appends fail alike, and the scheduler
  sees each pass of the puller up to a `timing.poll_interval` later.
- **A closed ticket's title stays in the database** while a workspace holds its repository, with
  the rest of what the forge last said of it, unless the forge no longer has the issue.
- **A ticket or a repository that holds too much text waits**, with a warning in the logs alone: a
  ticket over 4 MiB, of its body and of the maintainers' answers, and a
  repository over 200 MiB in all. The comments of anyone else do not count.
- **What a run left is kept until its workspace is deleted.** Its manifest, its bundle, up to
  512 MiB, and its transcript, up to 256 MiB, stay in the database, which grows with each run, and
  in its backups: no setting makes them expire, and no quota keeps one workspace's agents from filling
  the disk that the accounts, the event log and the instance lock need too.
- **A run in a container or a pod killed with Fournil loses its session.** Its transcript reaches
  the database when the run ends or Fournil stops; the local runner's, every second while the store keeps up.
- **The schema is checked at start only.** A `fournil standalone` or `fournil ui` already running when a
  newer `fournil migrate` comes goes on with the schema it started on until it stops.
- **The scheduler believes the puller.** Who set a ticket `ready`, what a person answered, whether CI is
  green and which head was reviewed are what the puller's database role says they are: whoever holds it can have
  Fournil work on an issue nobody approved, and spend its workspace's budget. The role can also stop the
  other pullers and hide a repository, and appends any event. It neither files a run or a command nor
  reads a model credential. A branch protection on the forge is what a merge still meets.
- **One private key opens forge credentials, model credentials and webhook URLs alike.** `fournil puller` and `fournil publisher`
  hold it to reach the forges, for the workspaces of the others too. What keeps the model credentials
  from either is its database role, which does not read them: one taken over acts on the forges with the
  credentials of every workspace, and opens the model credentials as well once its key meets a copy of the
  database or the password of a role that reads them, the scheduler's, the UI's or the owner's. So
  give each its own role's password alone, never the configuration's other secrets.
- **The scheduler believes the publisher.** The gates check the files of a change, and the
  reviewer reads its diff, as the publisher reports them; and a ticket goes back to its author once
  the publisher says that auto-merge is off. Its database role alone is enough to lie on each. It
  also reads the manifests and the bundles of every workspace, and appends any event, a message to
  the agents of a project included, which the broker delivers as another run's. A publisher taken
  over also opens the forge credentials of every workspace, with the private key and its role: the
  forges' own rules, branch protection and required checks, are what it still meets.
- **A broker taken over speaks for the runs in flight.** Its database role reads the messages of every
  project with an author run in flight, in every workspace, and posts and reads in the name of any of
  these runs, within the 10 messages of each but with no limit on what it says they read. It can also hold
  the row of such a run, which then ends or stops only once it lets go, and with it the runs a stopped
  instance left, which are ended together: each try gives up after ten seconds, which its tick waits. The runner
  that follows it cannot renew it meanwhile, and stops it after 15 seconds. It reaches no
  other event, and the tokens by their SHA-256 alone; the process itself sees those the runs send it.
- **A run left behind by a crash keeps its access to the broker** until the scheduler ends it, 30 seconds
  after its runner last renewed it, or once another instance takes the instance lock when the scheduler
  stopped too.
- **Two publishers may do one command at once for some ten seconds**, when the first loses the
  database in the middle of it: the second starts it again at once, the first notices at its next
  sign of life. The ticket's next commands wait for the second alone, so a request the first had
  already sent may reach the forge after them. A push then fails, the branch having moved; auto-merge
  can come back on, for the approved commit alone, after it was turned off. Fournil turns it off again
  when it sees it in `ci` or `review`, but not while the author works on a change a maintainer requested:
  the forge may then merge the commit the reviewer approved.
- **Two repositories whose remotes hang can hold the publisher for ten minutes**: their commands take
  its four places, and every other one waits, turning auto-merge off included.
- **A publication replaces what a person pushed to the ticket's branch while its author worked.** Only
  a push that comes during the publication itself makes it fail.
- **A change whose diff exceeds 64 MiB stays in `review`**, with a warning in the logs at each try:
  the queue does not hold it, and no person is told.
- **Stopping Fournil can take ten minutes**, the time a command of the publisher may last. What
  supervises it may kill it sooner: the next start does the command again.
- **`fournil standalone` holds several roles.** It runs the web UI, the scheduler and, unless its
  runs are pods, the model gateway in one process, so it connects as each of them, and a takeover
  of its web UI reaches the others' tables too. Its puller, its publisher and its broker share the scheduler's role,
  as the first two do in `fournil controller`, which the Docker Compose mode runs: their narrower roles
  only hold in processes of their own, as in the Kubernetes mode.
- **`fournil migrate` holds every role's password.** It sets each role's password from the file
  the configuration names, so its job mounts all of them, beside the owner's.
- **A run pod reaches a database that has a public address.** The policy of the run pods opens the
  internet, and the runner's checks do not try the database: the database's own rules, or an exception
  added to the policy, keep the runs from its port, and its password from anything more.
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
  drops until they are applied again, as the Docker Compose mode does, and the check tries the host, the database, the
  metadata endpoints and one other container, not every address the host routes to: another
  machine of the host's network stays out of reach only through the firewall's ranges. Nothing
  bounds the disk a run's files take but the filesystem of the engine's data root.
- **A run pod or container installs its repository's tools on every author run**: nothing of a run
  outlives its pod or container, so a repository with a heavy `mise.toml` pays its download each
  time. A [tools image](/security/sandbox/#the-tools-image) that holds them already spares it.
- **The local runner has no container for a tools image**: a repository that names one has its commands run
  with the tools of the host.
- **A tools image is pulled with the credentials of the engine or of the cluster's nodes**, or none: a
  workspace holds no registry credential, and a private image those reach, in a registry `allowed_hosts`
  names, is one any workspace may name. The Docker runner removes none it pulled.
- **A tools image has five minutes to come**, or
  [`runner.kubernetes.start_timeout`](/reference/configuration/#runnerkubernetes): past it, the run ends with `tools_unavailable`. A ticket whose
  repositories also take minutes to fetch can reach the ten minutes a run has to start first: it is
  then started again, with no attempt counted.
- **On Kubernetes, a volume a tools image declares may not count against `storage`.** containerd gives it a
  writable directory of the node, unless its `ignore_image_defined_volumes` is on, and the groups the image
  gives the user 65532 are added to its processes.
- **An author's run takes two containers**: pi's own uses up to one CPU and 1 GiB of memory over what the
  operator gives a run.
- **The commands of a run share pi's network**, the model gateway and the broker included, but not the
  tokens that make either answer.
- **pi's own file tools act in pi's container.** `read`, `edit` and `write` reach what pi can: the
  workspace, but also its session. Under the Kubernetes and Docker runners, they neither read the
  environment that holds the run's tokens nor change the files of Fournil's that pi obeys, its settings,
  models and credentials. This rests on what the pinned pi reads: another place where it would take a
  command from a file the agent can write would run it next to the tokens.
- **A command can end or replace the server that runs its run's commands**, and make up what the next ones
  print. It fools the agent of its own run alone.
- **Under the Kubernetes runner, a command out of memory ends the tools container**, on a cluster that kills a
  container whole. The agent's next commands fail with status 125 while its run goes on and
  spends its budget, and what it committed is lost: the run ends as crashed, and counts as an attempt.
- **A message reaches an agent when it reads.** The unread messages come with each start and
  resume of a run, and when the agent calls `read_messages`, which it is told to do before ending
  with `done`; nothing interrupts it mid-run.
- **A resumed session is what the earlier run's agent left of it.** pi replays every turn of the
  session file to the model, a system turn included, and the agent of that run could write any:
  a run that resumes a session reads instructions its earlier run may have planted.
- **No atomic change across repositories.** Linked tickets merge one at a time, in dependency
  order.
- **Context repositories are read, not built.** Nothing is installed and no test runs in them.
- **No dependency between repositories that share no project.** A ticket with one goes to a person.
- **A repository in two projects links them.** Its agents read the repositories and the messages of
  both, and can repeat in a commit or a message of one what they read in the other. A project keeps
  apart the runs of repositories that share none; it hides nothing from the workspace's members.
- **A run keeps until its end what it started with.** A repository leaves a project while no run is in
  progress on it, but the runs of the other repositories of the project keep its mirror. The
  scheduler reads the projects once per tick: a run the tick under way starts later, which a slow
  forge can delay by minutes, has the mirrors and the messages of the projects as they were.
- **A message stays in the projects it was posted in**, and is read there after the repository of its
  author has left them.
- **A commit keeps what its author read.** Taking a repository out of a project ends the conversations
  that read it, not the commits, the pull requests, the questions, the reviews and
  the messages they left, which a later run may be given.
- **A wide context costs fetches and disk**: every repository that shares a project with the ticket's is
  mirrored for the workspace alone, and fetched before each run. A start is stopped after ten minutes, and the next one
  keeps only the mirrors already fetched: a run whose copies alone, or one of whose fetches, take
  longer never starts.
- **The first workspace to attach a repository manages it.** Any account that administers it on the
  forge can be the first, and another workspace then finds it taken, without being told by whom.
- **A right lost on the forge shows late.** Fournil checks that the account administers a repository
  when it is attached, from a list up to ten minutes old, and not again. While the
  forge does not answer, that list serves for up to an hour. Afterwards, it is the forge
  that refuses the calls of an account it no longer lets in.
- **A renamed repository can be managed twice.** Fournil knows a repository by its path: one workspace
  may keep the former path, which the forge redirects, while another attaches the new one.
- **Quotas count accounts, not people, and nothing limits the instance as a whole.** Someone with several
  accounts, or whose teammates each create a workspace, has the [quota](/operate/accounts/#quotas) of
  each. Together, the accounts can fill the host or the cluster the runs go to, whose own quotas are what
  it meets.
- **Workspaces that share a quota have no guaranteed turn.** A busy one can keep the others of the same
  creator waiting, and its members use up the quota of someone who may have left it. That person cannot
  see which workspace does: an instance admin can only raise their quota.
- **The quota on time is for a run, not for a ticket.** When all go past it, the author runs as many
  times as the workspace gives a ticket [attempts](/use/models-and-budgets/), up to 100, the spec check
  and the reviewer as many in a row each, and all of them again each time a maintainer sets `ready`.
- **Two schedulers can start a few runs past a quota** when the database cuts the connection that holds the
  [instance lock](/architecture/components/#the-instance-lock): for a few seconds the first one goes on
  with its count while the second makes its own.
- **A ticket held back by a quota does not say so.** It waits in its state, and only the scheduler's
  debug logs tell why.
- **A run can last a little longer than its quota**: it is stopped at the scheduler's next pass, up to
  [`timing.poll_interval`](/reference/configuration/#timing) later or more when passes are slow, and none
  is while no scheduler runs. The `deadline` of its pod or container still ends it. The time a run takes to
  prepare, before its engine starts, does not count.
- **A runner or a broker taken over escapes the quotas**: the database role of the first writes when
  its runs started and ended, and that of the second can hold the row of a run, which is not stopped
  meanwhile.
- **A run stopped for its time may not be recorded so.** When its runner is cut off from the database around then,
  it can end as `interrupted` or `cancelled` instead, and an author's run then uses up no attempt.
- **A slow forge delays the others.** A pass lasts as long as its slowest connection, a minute or so,
  and a tick up to a minute and a half longer when contexts are slow to read. The workspaces take turns, so each one's
  runs start in the end, later the more slow workspaces there are. In the same way, a connection's
  repositories and tickets are all read in the end, later the more of them are slow. A
  GitLab instance the operator allows can also redirect git to another host over HTTPS, which gets no
  credential.
- **No GitHub Enterprise Server as a forge.** Workspaces connect accounts of github.com, and of the
  GitLab instances the operator allows.
- **A purge leaves the event log.** The event log is history, shared by every workspace, and keeps
  the deleted workspace's events: `event_log` grows with the work, and Fournil deletes none of its
  rows.
- **Costs are the model gateway's estimates** and can differ from the provider's bill: it
  prices the tokens the provider reports with the prices of pi's catalogue of the pinned version,
  or those an endpoint declares, and counts an answer that reports no usage from its size.
- **The model gateway speaks the APIs pi uses**: Anthropic's messages and `OpenAI`'s chat
  completions. An engine that calls another endpoint of a provider is refused it.
- **A run's token crosses the runs' network in clear**: the run
  pods and containers reach the model gateway over HTTP, guarded by the NetworkPolicies, the Docker
  host's firewall and the tokens, not by TLS.
- **The model gateway needs the database for every call**: while PostgreSQL is away, no replica lets
  a call in, and the runs under way fail once pi has given up trying again.
- **A gateway taken over reads the credentials of the runs in flight**: its private key and its
  database role open those of the leases, and change their counts. The key also opens the leases a
  copy of the database holds. The remedy is a new key pair for the gateway and a new credential for
  every provider whose runs it served.
- **A run's token outlives its runner by up to 30 seconds**: when Fournil dies, every replica of the
  model gateway lets the run's calls in until then, within its budget if it has one, and finishes those
  it let in. The lease itself, with its sealed credential, stays until the first pass of the next
  Fournil, which records what the run used and deletes it.
- **A jump of the database's clock can fail the runs in flight**: past 30 seconds, either way, as when
  its machine wakes from sleep, the model gateway refuses the calls of every run until its runner shows
  it again, up to five seconds later, and the scheduler can take the run for abandoned.
- **A run can be held back by those sharing its day**: a call the others' reservations leave no room
  for is refused with a 429, and a run whose engine gives up trying again ends as crashed, which
  counts as an attempt.
- **An agent can delay the first call of another run**: it can flood the gateway with made-up
  tokens, and a token a replica has not served waits behind them to be looked up, until a 503 that
  pi retries. The calls of the runs a replica already serves do not wait.
- **A call whose replica died is charged its reservation**, which can be more or less than what the
  provider bills for it.
- **A run's reservation counts its input by its bytes**: images, documents and a thread's
  earlier messages cost more tokens than that, so concurrent calls can take a run that much
  further past its budget before the provider's counts arrive.
- **A push to an approved pull request keeps GitHub's auto-merge on until the scheduler's next
  pass**: GitHub turns it off only for a push by an account without write access. If the new head
  meets the repository's rules before that pass, or while `fournil standalone` is stopped, GitHub
  merges it without a review. A rule requiring a person's approval, dismissed by new commits, is
  what holds the merge. GitLab cancels auto-merge itself on a push.
- **Fournil watches auto-merge only on a ticket in `ci`, `review` or `merging`**, where it turns off
  what covers a head the reviewer has not approved, a person's auto-merge included, and when a ticket
  leaves `review` for any state but `merging`. Auto-merge a person enables in another state stays
  on until Fournil next pushes to the pull request. So does Fournil's own on a ticket it stops
  working on in `merging`: its label changed or its issue closed by a person, its author no longer
  allowed, the account that set `ready` without triage access any more, its repository out of the
  workspace, or a workspace without default models.
- **Fournil does not turn auto-merge back on while a ticket stays in `merging`**: it cannot tell
  its own turn-off from a person's. A ticket there whose auto-merge went off, then whose change
  request was withdrawn, waits for a person to merge it.
- **Fournil guards only the sensitive paths a workspace keeps**: where its owners or admins removed
  the paths of CI definitions or agents' instructions, or a repository allows them, and auto-merge
  is on, a change to them merges once the agent reviewer approves it. The runs that follow read
  those instructions.
- **A sensitive path guards a file's name, not what it brings in**: where an `AGENTS.md` or a
  skill is a symbolic link, or tells the agent to read another file, a change to that other file
  merges unless a sensitive path holds it too.
- **Sensitive paths count case, a file system may not.** Where the runs happen on one that ignores
  it, such as macOS's by default, a file added as `agents.md`, `Mise.toml` or under `.Agents/`
  answers to the name pi or mise asks for, and can take the place of the one the repository holds.
  No default path holds such a name.
- **A sensitive path added while a pull request waits to merge may come too late**: Fournil
  measures the change and turns auto-merge off over the passes that follow, and the forge merges in
  between if its checks end. Turn auto-merge off on the forge to be sure.
- **A change too large to match counts as sensitive**: past a fixed amount of matching, thousands
  of files against full lists of globs, a person merges it.
- **Fournil never takes a pull request out of GitHub's merge queue**: turning auto-merge off acts on
  one still waiting to enter it.
- **Anyone who can request changes on a pull request keeps it from merging on its own** once
  Fournil sees the request, unless the forge merges first. When the request still stands at the approval,
  or comes after it, a person merges, even once it is dismissed on the forge.
- **A comment posted between the last five minutes of a run and its question can pass for that
  question**, once edited into a copy of it: what a maintainer wrote between the two then counts as an answer.
- **A bot with a role on a GitLab project counts by that role**, as an account of a person does, and so
  does a GitHub machine user. One that copies an outsider's words into a comment passes them to the
  agent that asked a question.
- **Anyone who can comment on an issue can quiet its reminders**, by copying the hidden marker of one:
  the questions still show in the web UI.
- **An edit made just before `ready` goes unnoticed**: a maintainer who read the issue earlier starts
  the ticket on a text they did not see. Reload the issue before labelling it.
- **An edit stops its ticket at the next read of the forge**, not at once. Until then a run that read
  the earlier text goes on with it; none starts on the new one.
- **What an issue links to can change without the issue being edited**, an image or a page an agent opens.
- **An issue's author can stop its ticket** by editing it, as they can by closing it. So can anyone who
  has GitLab add a thousand notes to it after `ready`, such as mentions from other issues.
- **On GitLab, an edit is told by the wording of the note it leaves**: a version that words it otherwise
  hides the edits until Fournil knows the new wording.
- **A ticket opened through the API is its connection's on the forge.** The issue's author is the account
  of the workspace's forge connection, and its first line says it came through Fournil, not who asked: that
  is in the logs of the web UI alone. In a repository that takes only issues opened by some accounts, listing
  that account lets every member of the workspace open eligible ones.
- **A member opens issues without an account on the forge**, in any repository the workspace manages. Give
  the viewer role to someone who should not.
- **An issue can hold text its page does not show**, such as an HTML comment, which the agent reads. A
  maintainer who did not write a ticket reads its source before labelling it. Mentions and references to
  other issues in the text are the forge's to follow: they notify and link in the connection's name.
- **A member can tell whether an issue exists, or was closed without a merge**, a confidential one included, in a repository that shares a
  project with the ticket's, by naming it as a dependency.
- **A ticket asked for twice is two issues.** The API has no key that makes a call safe to send again, and
  when the forge or the publisher fails while the issue is opened, the caller is told to look for it.
- **Four slow openings hold a publisher's places**: the tickets other workspaces ask for meanwhile are
  refused after 12 seconds, unless another publisher runs.
- **What a person's agent puts in a ticket is published** to whoever reads the repository, and Fournil
  does not look for secrets in it.
- **Without a budget, nothing caps what a ticket spends**: whoever has triage access or more on a
  repository of the workspace starts tickets that only their attempts stop, and some runs are no
  attempt: the review each new head of an approved ticket asks for, and the run each maintainer's
  reply to an agent's questions starts. The
  gateway token of a run without a budget, once leaked, spends until the run is closed.
- **The model gateway limits each run's calls, not its connections**: it sets no cap on the
  connections a run pod opens, nor a deadline on the headers that open a request.
- **The model gateway forwards what the pinned version of pi sends**: a version that sends a new
  field, beta or tool type has its calls refused until the gateway lets it through.
- **A published image is never rebuilt**: a vulnerability found after its release stays in it, and in
  the instances that run it, until a new release and until they move to it. Its attestation says which
  commit and workflow built it, not that the commit is a good one: whoever can push to Fournil's
  repository can publish an image.
- **The scan of the runs' image sees its Debian and npm packages alone**: a vulnerability of Node.js
  itself, of the OpenSSL it embeds or of the relay's crates does not stop its publication, nor fail the
  daily scan of the image. The scan of the lockfiles covers the crates.
- **The default tools image of an unreleased commit is scanned when it changes, not daily**: the daily
  scan covers the published images of the last release. Rebuild your own to get the fixes of its Debian
  packages.
- **pi applies nothing of `.claude/skills` nor of `.pi/`.** A repository's skills reach the author from
  `.agents/skills` alone, and the extensions, MCP servers, settings and prompts it declares for pi are
  not loaded; its `CLAUDE.md` is read only where it has no `AGENTS.md`, and an `AGENTS.override.md`
  replaces both.
- **The author's pi follows the symbolic links of its branch.** An `AGENTS.md` that is one hands the
  model any file pi can read, as the agent's file tools can. Under the local runner, that includes pi's own
  environment, with the run's tokens; the image of the other two keeps it unreadable.
- **The outcome is text the model writes.** No model is held to the outcome's schema: a last
  message without a valid outcome ends the run as crashed, and the attempt counts.
- **A rotation keeps a leaked private key from nothing already copied.** Every credential a copy
  of the database holds opens with the key it was sealed to: only new credentials at each
  provider undo the leak.
- **A compromised `fournil ui` reads the credentials typed into it**, which it seals: only those
  already stored stay out of its reach.
- **The symmetric key of `legacy_key_file` still opens the copies of the database** taken before
  its credentials were sealed again: destroying the key, or those copies, ends that.
- **`allowed_hosts` matches names, not addresses.** A name an allowed domain resolves to an
  internal address, by a record someone else could create under a `*.` entry, is reached; and a
  host listed for one purpose serves the other, a GitLab instance as a model endpoint included.
- **A webhook shows the workspace's work to everyone in its chat**: titles, agents' questions and
  costs, to people who may have no account on Fournil. Removing a webhook takes back nothing it posted.
- **A host in `webhook_hosts` takes posts on any path**: a workspace admin picks the whole URL, and
  learns from the reason shown whether the host took the message, refused it or did not answer.
- **A GitHub App is managed on GitHub by whoever owns it.** Removing a person from the
  workspace leaves them the owner of an app they created on their own account: they can still
  generate its keys, change its permissions or add a webhook there.
- **A forge connection is checked once an hour, or after a call its forge refuses.** A token revoked
  at the forge serves nothing, but the UI shows the connection usable until then. Only the calls of
  the process whose scheduler is at work bring a check forward, not those of a puller, a publisher or a
  waiting controller beside it.
- **A connection that no longer reaches a repository is not replaced** while its credential works.
  After a GitHub App is uninstalled from an account, the calls about its repositories fail until they
  are detached or the app is installed again.
- **A forge that refuses a working token stops the runs it serves**, when the workspace has no other
  connection for the repository: they start again from the last pushed work once a check passes. A run
  stopped this way uses up no attempt, so with a connection that comes and goes only the budgets bound
  what such runs cost. Each one is given the changes requested of the author again, which its session
  adds to those it already holds.
- **An unusable connection holds back whole projects.** No run starts on a repository while one that
  shares a project with it, a context included, has no connection that serves it.
- **A switch changes who Fournil is on the forge.** The pull requests it opens and the comments it
  posts from then on come from the other connection's account, with that account's rights, which can
  be a person's.
- **A run that ends just as its ticket stops being tracked can have no `run.ended`**: the
  scheduler reports the ends of the runs of the tickets it advances and of the runs it cancels,
  and a run that ended before the tick that found its ticket untracked is neither.
