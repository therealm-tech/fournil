---
title: Workspaces
description: "Create a workspace, attach repositories, invite members."
sidebar:
  order: 1
---

## Creating one

Someone signed in who belongs to no workspace, and anyone who picks *Create a workspace* in the
switcher, follows a guide: the workspace, a first [forge connection](#forge-connections), the
repositories to attach, then a first model provider and the default models. Every step but the workspace can be skipped; without default
models, no ticket starts. The guide creates neither profile nor budget: tickets spend without a
limit until one is [picked](/use/models-and-budgets/#budgets). Opened again at `/w/<slug>/setup`, it
resumes at the first of these the workspace lacks. Someone who joins through a member invitation lands in that workspace, without the guide.

## Repositories

Owners and admins attach repositories under *Repositories*, several at once, from the list of
those a [forge connection](#forge-connections) reaches. Each is attached for one use:

| Use | What Fournil does with it |
| --- | --- |
| managed | works on its tickets, pushes branches and opens pull requests |
| context | lets the workspace's agents read it, never writes to it |

One workspace at a time manages a repository, through an account that administers it on the forge:
a GitHub App installed on it, a GitHub token whose owner has the admin role, or a GitLab token with
the Maintainer role. One that another workspace manages shows as such, without saying which, and can
still be attached as context. The list refreshes every ten minutes, and every minute while it is
empty or the forge does not answer. A workspace holds up to 200 repositories, both uses together.

*Edit* sets how Fournil works on a managed repository, from its next pass on:

| Setting | Default | What it does |
| --- | --- | --- |
| Runs at once | 1 | How many of its tickets run in parallel, up to 100. |
| Merge pull requests that pass their checks and review | off | Enables the forge's native auto-merge once every gate passes. Needs a required CI check on the repository. |
| Sensitive paths | none | Globs that keep auto-merge off for a pull request touching them, on top of the [built-in ones](/security/invariants/). `**` stands for any number of directories, `*` for any part of a name. Up to 100, each at most 16 names deep. |
| Only issues opened by | anyone | The forge accounts whose issues become tickets. |

*Detach* cancels the runs going on the repository, once confirmed. Its labels, branches and pull
requests stay on the forge, and its history and costs stay in the workspace.

## Members

Anyone signed in creates a workspace and owns it. Its owners and admins invite people under
*Members* with a link that works once, for 7 days, for someone who already has an account. The
link shows the workspace's name and the role, and joins only once the person clicks *Join*.

## Roles

A role says what each member does:

| Role | Reads | Manages |
| --- | --- | --- |
| owner | everything | the workspace, deleting it included, and every member |
| admin | everything | its settings, members and viewers |
| member | everything, transcripts and agents' messages included | nothing |
| viewer | the board, tickets, costs and history, without what agents wrote | nothing |

The last owner can neither leave nor be demoted. An instance admin reads no workspace it is not
a member of. Deleting a workspace removes its members' access, its model credentials and its forge
connections at once; Fournil then stops its runs and erases their mirrors, clones,
artifacts and transcripts. The mirrors on a machine whose `fournil standalone` was not the one at
work [stay there](/security/limitations/).

## Forge connections

Owners and admins connect the workspace's forge accounts under *Forge connections*: a GitHub App,
created on GitHub from Fournil in a few clicks and then installed on the accounts it reaches, a
GitHub fine-grained token, or a GitLab token with the `api` scope and its instance's URL. The instance must be one the operator's
[`allowed_hosts`](/reference/configuration/#allowed_hosts) names. Fournil asks the forge whose token it is before saving it, shows the account, its scopes and when it expires, and
says on the board when a token expires within 14 days or no longer serves. *Edit* renames a
connection or takes a renewed token; the token itself is never shown again. How tokens are checked,
sealed and watched is in [Forge connections](/workflow/forge-connections/). When a
connection stops working, its repositories
[switch to another one](/workflow/forge-connections/#switching-to-another-connection) of the workspace
that reaches them. Deleting a connection does the same, and detaches the repositories no other reaches,
once confirmed.

How a workspace bounds what each person and each run reads is in
[Workspaces](/workflow/workspaces/).
