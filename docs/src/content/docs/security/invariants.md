---
title: Invariants
description: "What must hold for Fournil to be correct and safe."
sidebar:
  order: 4
---

What must hold for Fournil to be correct and safe. A change that breaks one of them is a bug,
whatever the test suite says.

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
  `CLAUDE.md`, `mise.toml`, and any Fournil settings in the repository. A release skill lives
  under `.agents/`. The built-in list is `DEFAULT_SENSITIVE_PATHS` in
  [domain/src/config.rs](https://github.com/therealm-tech/fournil/blob/main/domain/src/config.rs);
  a repository's [`sensitive_paths`](/reference/configuration/#projectsrepositories) add to it.
- **A dependency is satisfied when the issue it points to is merged**, not merely closed. A
  dependency closed as not planned, or outside the ticket's project, sends the dependent ticket to
  `needs-human`.
- **A repository Fournil releases publishes its artifacts from the tag**: its CI, started by the
  tag `v<version>`, builds them and adds them to the release Fournil published, rather than
  creating one. Fournil writes the version into the manifests in the release commit, and nothing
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
  of the cluster but DNS, the broker's port and the model gateway's; `fournil standalone` starts no run
  in a namespace whose run pods reach the API server, their node or a metadata endpoint.
- **A run container mounts nothing of the host and reaches neither the host nor another
  container**, but the broker's port and the model gateway's; no run starts in a container that
  reaches the host, the database, a metadata endpoint or, at start-up, another container of its
  network.
- **The broker serves the pod network only from inside the cluster**: `runner.kubernetes.broker`
  is refused alongside a kubeconfig, since no NetworkPolicy would guard it.
- **Only `fournil migrate` connects as the database's owner.** Every other command connects as
  its component's role, granted the tables its component needs and nothing else; the broker's
  and the gateway's roles reach no table but the schema's version. `fournil migrate` refuses a
  component's role that is the owner, that can do more than its grants, or that serves another
  database ([Database roles](/architecture/components/#database-roles)).
- **No component starts on a schema its build does not expect**: `fournil standalone` and
  `fournil ui` refuse to start until `fournil migrate` has applied every migration of their build, and none
  other.
- **No run starts without the instance lock**: the runner refuses a start while the lock is
  lost, even in the middle of a tick.
- **Only the loop of `fournil standalone` opens a model credential or a forge connection's
  token.** The web UI, served by `fournil ui` or by `fournil standalone`, seals one to the public
  key and is given no private key; the private key never enters the database.
- **Fournil never handles a model provider login.** The credential of a workspace's provider
  lives in the database, sealed, and in the model gateway's memory while a run uses it; Fournil's
  own environment never holds it.
- **A forge connection's token never leaves the API it entered.** It is sealed in the database;
  no answer, log, error or event carries it, and `connection.expiring` names the connection and
  its account, never the token.
- **What a run is charged rests on nothing the run writes.** The model gateway counts it from
  the provider's answers, and the runner records what the gateway counted; no engine reports a
  usage. This holds under the Kubernetes and Docker runners: under the local runner, the agent
  runs as Fournil's account, which writes the artifact store and the database.
- **No run of the Kubernetes or Docker runner gets a model credential.** It gets a token of its
  own, which reaches its own model through the gateway, until it ends or spends its budget.
