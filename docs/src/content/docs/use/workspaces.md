---
title: Workspaces
description: "Create a workspace, attach repositories, invite members."
sidebar:
  order: 1
---

## Creating one

Someone signed in who belongs to no workspace, and anyone who picks *Create a workspace* in the
switcher, follows a guide: the workspace, the forges the instance is connected to, its
repositories, which an instance admin attaches there and anyone else asks one for, then a first
model provider and the default models. Every step but the workspace can be skipped; without default
models, no ticket starts. The guide creates neither profile nor budget: tickets spend without a
limit until one is [picked](/use/models-and-budgets/#budgets). Opened again at `/w/<slug>/setup`, it
resumes at the first of these the workspace lacks. Someone who joins through a member invitation lands in that workspace, without the guide.

## Repositories and members

Anyone signed in creates a workspace and owns it. An instance admin attaches repositories of the
configuration to it under *Admin*, one workspace at a time; its owners and admins detach them
under *Repositories*, and invite people under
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
connections at once; `fournil standalone` then stops its runs and erases their mirrors, clones,
artifacts and transcripts.

## Forge connections

Owners and admins connect the workspace's forge accounts under *Forge connections*: a GitHub App,
created on GitHub from Fournil in a few clicks and then installed on the accounts it reaches, a
GitHub fine-grained token, or a GitLab token with the `api` scope and its instance's URL. Fournil asks the
forge whose token it is before saving it, shows the account, its scopes and when it expires, and
says on the board when a token expires within 14 days or no longer serves. *Edit* renames a
connection or takes a renewed token; the token itself is never shown again. How tokens are checked,
sealed and watched is in [Forge connections](/workflow/forge-connections/).

How a workspace bounds what each person and each run reads is in
[Workspaces](/workflow/workspaces/).
