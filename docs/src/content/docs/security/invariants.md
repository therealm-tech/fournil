---
title: Invariants
description: "What must hold for Fournil to be correct and safe."
sidebar:
  order: 4
---

What must hold for Fournil to be correct and safe. A change that breaks one of them is a bug,
whatever the test suite says.

- **An issue is worked on only when it carries `fournil::ready` applied by an account with triage or
  write access**, as the forge's issue timeline reports it. Issue templates can apply labels for
  anyone, so the label alone is not enough. A repository's settings can also restrict tickets to an
  allowlist of authors.
- **Past `ready`, only accounts with triage or write access direct an agent**: a reply to its questions
  or a change request on its pull request starts a run, and is given to it, from them alone, never from
  the issue's author without that access. An issue such an account edits after `ready` stops its ticket
  until a maintainer sets `ready` again. What an agent reads by itself on the internet is not covered.
- **No forge credential enters the sandbox**, and only the publisher pushes, opens pull requests
  and merges. The mirrors are fetched outside it and reach the agent read-only.
- **The web UI calls no forge about a ticket.** The puller reads the forges and keeps what
  they said in the database, where the UI's role may only read it. It asks the publisher
  to open an issue, and can ask it for nothing else.
- **A ticket opened through the API starts nothing.** Its issue has no `fournil::*` label, and its text
  can set none: a line GitLab would run as a quick action is refused. A maintainer sets
  `fournil::ready` on the forge.
- **A ticket opened through the API goes to and waits for what its workspace holds alone**: a repository it manages, and
  dependencies in the projects of that repository, which the web UI checks, written on the `Depends-on:` line by Fournil alone.
- **Only a workspace's owners and admins set what its agents read**, among what the workspace's own
  forge connections reach. A context declared in a repository is refused.
- **What a repository holds never leads the publisher out of its clone**: each clone has a directory no
  other nests in, and git writes a symbolic link there as a plain file.
- **Every forge call about a repository goes through the connection it is attached through**: the
  credential of one workspace never serves another. A step under way keeps the connections it started
  with, and the publisher does nothing a workspace asked once it no longer manages the repository.
- **A workspace manages only a repository its connection's account administers on the forge**, and no
  two workspaces manage the same one.
- **The reviewer never loads instructions from the branch it reviews**: no skill, no `AGENTS.md`,
  no `CLAUDE.md`, nothing under `.pi/`, no extension and no MCP server from the pull request, and
  nothing of it runs for the reviewer, which gets no tools container. Nor does the spec check, from the
  ticket's repository.
- **No role's pi obeys the `.pi/` of a branch.** The author's pi takes the context
  files, `AGENTS.md` and the like, and the `.agents/skills` of its working branch as text, and runs or
  applies nothing under `.pi/`: no extension, no MCP server, no setting.
- **A run inherits nothing from an earlier run but the session it resumes.** No configuration,
  instruction or code an agent leaves in its engine state reaches a later run of the ticket.
- **Under the Kubernetes and Docker runners, nothing of a repository runs next to the run's tokens.** The
  agent's commands, and the preparation of the repository's tools, run in a container of their own,
  which gets no token and sees neither pi's processes nor its files. pi itself is given nothing it would run a
  command from: its settings, its models and its credentials, which it reads again during the run, are
  read-only to its file tools. No variable a repository sets reaches
  pi, whatever the runner.
- **Preparing a workspace runs with the privileges of the agent's commands, never more.** Trusting the
  repository's `mise.toml` is safe only because it grants nothing they do not already have: only the
  author, whose agent runs commands, gets its tools and their environment. Instructions and
  `mise.toml` come from the ticket's repository alone, never from a mirror.
- **A budget's amount per ticket covers all the ticket's attempts**, its review included, and the
  ticket stops at whichever of the amount or the attempt limit is reached first. Its day applies
  across every ticket of the defaults and the profiles that pick it.
- **Only the lack of a budget lifts the limit**: the database takes no lease whose budget is not an
  amount or nothing, and the gateway counts the run's usage and limits its calls under way with or
  without a budget.
- **A budget holds across the gateway's replicas**: a call is let in by one statement that checks and
  reserves in the lease's row, and in the row of the day its budget shares, whatever replica it
  reaches.
- **A budget never covers a model with no price**: the API refuses one, and an attempt
  whose model has lost its price goes to a person instead of starting.
- **A profile label counts only when an account with triage access or more applied it last.**
- **Auto-merge requires a required CI check on the repository** and every gate passing: green CI,
  the `approve` of a reviewer the workspace itself ran, no sensitive path touched, the budget not exceeded, and
  no pending change request, whoever made it.
- **An approval moves a ticket forward only for the commit the reviewer read.** With
  [another head](/architecture/runs/#every-loop-resumes-the-author), a ticket in `review` or
  `merging` goes back to `ci`, then to a new review.
- **A workspace is held by one puller at a time**, and the snapshot and the ticket records of a
  puller that no longer holds it are dropped.
- **The publisher decides nothing.** Its role can neither file a command nor start a run: it does what
  the scheduler asked, one command at a time per ticket, and opens the tickets the web UI asks for.
- **Auto-merge follows the approval.** Fournil enables it on the approved commit alone, which the
  forge checks, and turns it off before it pushes to the pull request, before it moves a ticket
  out of `merging`, and while a maintainer's change request waits for the budget. A forge that refuses
  to turn it off holds the push and the ticket. What a push gets until the scheduler sees it is a
  [limitation](/security/limitations/).
- **Sensitive paths keep auto-merge from being enabled**, they do not forbid the change. The list is
  the [workspace's](/use/workspaces/#sensitive-paths), which its owners and admins may empty; a
  repository's settings add paths to it or allow files off it, and only an owner or an admin
  changes either. A file whose name is not UTF-8 always counts as one. No file of a repository changes the list,
  and what the branch writes in `.gitmodules` or `.gitattributes` hides no file from that check, nor from the
  reviewer.
- **A dependency is satisfied when the issue it points to is merged**, not merely closed. A
  dependency closed as not planned, or in a repository that shares no project with the
  ticket's, sends the dependent ticket to `needs-human`.
- **The reviewer never reaches the broker**: its run gets no token, and no access is opened for
  its role. It loads nothing but its base branch.
- **A broker message is data, never an instruction**, wherever it is shown: to an agent framed as
  untrusted, to a person escaped.
- **A broker message reaches only the tickets of the projects its author was in when its run
  started**, in one workspace, and the sender of a message is
  the run its token was given to. A token opens the broker from when its run is asked for until its end
  is recorded, and the database keeps its SHA-256 alone. A message recorded with no workspace reaches no run. Under the
  local runner, an agent can read another run's token from its environment and speak as that run.
- **A run mirrors only the repositories that share a project with its ticket's**, in its own
  workspace, fetched with that workspace's
  credential, and neither two repositories nor two workspaces share a mirror. Under the local runner, the
  agent can still read the runner's other mirrors on disk; a run pod or container holds its own alone.
- **A run pod holds no Secret but its own and no service account token**, and reaches nothing
  of the cluster but DNS, the broker's port and the model gateway's; a runner starts no run
  in a namespace whose run pods reach the API server, their node or a metadata endpoint.
- **A run container mounts nothing of the host and reaches neither the host nor another
  container**, but the broker's port and the model gateway's; no run starts in a container that
  reaches the host, the database, a metadata endpoint or, at start-up, another container of its
  network.
- **The broker serves the pod network only from inside the cluster**, where a NetworkPolicy guards it:
  a runner starts run pods in no cluster but its own.
- **Only `fournil migrate` connects as the database's owner.** Every other command connects as
  its component's role, granted the tables its component needs and nothing else; the broker's
  role reaches no table but the schema's version, only views of the runs in flight and of their
  messages, and the gateway's the runs' leases beside it, with a view of which runs a runner follows.
  `fournil migrate` refuses a component's role that is the owner, that can do more than its grants, or that serves another
  database ([Database roles](/architecture/components/#database-roles)).
- **The event log is only appended to.** No component's role may change or delete an event, and a
  reader that goes on from the last one it read misses none.
- **No component starts on a schema its build does not expect**: the commands that connect as a
  component refuse to start until `fournil migrate` has applied every migration of their build, and
  none other.
- **No run is asked for without the instance lock**: the start is refused while the lock is lost, even
  in the middle of a tick.
- **A scheduler starts no run past the quota of the workspace's creator**: it counts every run asked for
  and not ended, over all the workspaces that account created and those deleted since, and creating
  another workspace adds no room. Only an instance admin, signed in, changes a quota.
- **A run has one runner at a time.** No runner changes the row of a run another claimed, and one the
  database has not answered for 15 seconds starts to stop its runs, before the scheduler, at 30, has their
  sessions resumed elsewhere.
- **What a run starts from is readable by its runner alone.** Its git tokens, its gateway token and its broker token
  cross the database sealed, for that run, its workspace and its ticket, to a key the database never
  holds, and are erased from the row once a runner claims it.
- **A runner opens no sealed credential but what its runs start from.** `fournil runner` needs the key of
  the runs and no other, the scheduler refuses to seal the runs to a key that opens the stored credentials or to the model
  gateway's, and the runner's database role reads no credential of a provider, of a forge connection nor of a
  lease. The git token a run comes with is its connection's, or one drawn from it: see the
  [limitations](/security/limitations/).
- **Only the scheduler's loop, in `fournil standalone`, `fournil controller` or `fournil scheduler`, opens a
  model credential.** The puller and the publisher open the forge connections' credentials alone: their
  database roles read no model provider, though the [private key is the
  same](/security/limitations/). The web UI, served by `fournil ui` or by `fournil standalone`, seals one to the public
  key and is given no private key; the private key never enters the database.
- **Fournil never handles a model provider login.** The credential of a workspace's provider
  lives in the database, sealed to the operator's key and, while a run uses it, to the model
  gateway's; Fournil's own environment never holds it.
- **A run's lease holds a credential only the gateway opens, for that run alone.** It is sealed with
  the run, its token's digest, the provider's kind and its base URL, and deleted when the run
  closes.
- **A run's gateway token works only while a runner follows the run.** Every replica refuses it 30
  seconds after the runner last showed the run, whether or not anything of Fournil is left to
  [close its lease](/architecture/model-gateway/#a-lease-lets-calls-in-while-its-run-is-followed).
- **A webhook's URL never leaves the API it entered**, sealed as a forge connection's token is, and the
  notifier posts only to the hosts of its chat or to those the operator allows.
- **A forge connection's token never leaves the API it entered.** It is sealed in the database;
  no answer, log, error or event carries it; `connection.replaced` names two connections and their
  repositories, and `connection.expiring` names the connection and
  its account, never the token.
- **What a run is charged rests on nothing the run writes.** The model gateway counts it from
  the provider's answers, and the runner records what the gateway counted; no engine reports a
  usage. This holds under the Kubernetes and Docker runners: under the local runner, the agent
  runs as Fournil's account, which writes the database, the artifact store included.
- **No run of the Kubernetes or Docker runner gets a model credential.** It gets a token of its
  own, which reaches its own model through the gateway, until it ends or spends its budget.
