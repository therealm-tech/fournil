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
| context | lets the workspace's agents read it, those of its [projects](#projects) when there are several, never writes to it |

One workspace at a time manages a repository, through an account that administers it on the forge:
a GitHub App installed on it, a GitHub token whose owner has the admin role, or a GitLab token with
the Maintainer role. One that another workspace manages shows as such, without saying which, and can
still be attached as context. The list refreshes every ten minutes, and every minute while it is
empty or the forge does not answer. A workspace holds up to 200 repositories, both uses together.

*Edit* sets how Fournil works on a managed repository, from its next pass on:

| Setting | Default | What it does |
| --- | --- | --- |
| Runs at once | 1 | How many of its tickets run in parallel, up to 100, within the [quota](/operate/accounts/#quotas) of whoever created the workspace. |
| Priority labels | none | The repository's own labels that put a ticket ahead of the others, the most urgent first. Up to 100. See [the order tickets start in](/workflow/ticket-lifecycle/#the-order-tickets-start-in). |
| Merge pull requests that pass their checks and review | off | Enables the forge's native auto-merge once every gate passes. Needs a required CI check on the repository. |
| Sensitive paths | none | Globs of files whose change a person merges, on top of the [workspace's](#sensitive-paths). Up to 100, each at most 16 names deep. |
| Allowed paths | none | Globs of files the workspace's sensitive paths leave alone in this repository, with the same limits. A file on one of the repository's own sensitive paths stays sensitive. |
| Tools | from the repository | What [the commands of its agents run in](#the-tools-of-a-repository). |
| Only issues opened by | anyone | The forge accounts whose issues become tickets. |

*Detach* cancels the runs going on the repository, once confirmed. Its labels, branches and pull
requests stay on the forge, and its history and costs stay in the workspace.

### The tools of a repository

An author runs the repository's commands, its build and its tests, with the tools this setting gives them:

- **From the repository**: Fournil installs what the repository's `mise.toml` declares, in the operator's
  image.
- **None installed**: the same image, with git and a C toolchain, and nothing the repository declares. For a
  repository whose tools do not install, or whose agents only write text.
- **Own image**: an image of yours that holds the tools, which starts faster than installing them at each run.
  Give its full name and its digest, `ghcr.io/acme/tools@sha256:…`: the runs keep the image you chose until
  you change it here. Its registry is one the operator
  [allows](/reference/configuration/#allowed_hosts), and
  [Run sandbox](/security/sandbox/#the-tools-image) says what the image needs.

When the image does not come within five minutes or does not start, or a tool does not install, the run ends as *tools unavailable*, at no cost.
It counts as an attempt.

## Projects

Every repository of a workspace is in one project, which the UI does not mention: its agents read
all of them. Split them when agents should read fewer, or when two sets of repositories have nothing
to say to each other. Owners and admins manage projects from *Settings*, under *Manage projects*:
they create, rename and delete them there, and pick the default one, which new repositories join and
which cannot be deleted.

From the second project on, *Projects* shows in the menu, a selector there picks the project the
board and the lists show, and *Repositories* gets a column. *Projects*, on a repository's row, picks
the ones it is in, several if need be: agents working on it then read them all.

A repository leaves a project only while no run is in progress on it, and a project is deleted under
the same condition for each of its repositories. A ticket not started that depends on another it
no longer shares a project with waits for a person, and one in progress whose agent read a repository it
no longer shares a project with goes on in a new conversation, from the issue and the last answers or changes
requested. When its run was stopped before its end, it has the issue alone. What a project bounds is in
[Workspaces](/workflow/workspaces/#projects).

## Sensitive paths

A pull request that touches a sensitive path is never merged by Fournil: a person merges it. Owners
and admins edit the workspace's list under *Settings*, as globs, one per line, from the root of the repository:

| Glob | Matches |
| --- | --- |
| `infra/**` | every file under `infra` at the root |
| `**/infra/**` | every file under any directory named `infra` |
| `**/*.tf` | every `.tf` file; `*.tf` alone, those at the root only |

`**` stands for any number of directories, `*` for any part of a name. Every other character stands for
itself, `?`, `[` and `{` included, and case counts.

A workspace starts with a copy of the instance's
[list](/reference/configuration/#sensitive_paths), which it no longer follows. The page shows how
the two differ, and *Use the instance's list* takes it again. A change applies
from Fournil's next pass, to the pull requests already waiting to merge too: it takes auto-merge off
those that touch a path just added, which the forge may merge
[before that](/security/limitations/).

:::caution[An empty list guards nothing]
The list may be emptied, and any repository can allow files off it. Where auto-merge is on, a change to
the CI that checks it, or to the instructions of the agents that write and review the next ones,
then merges on the agent reviewer's approval alone.
:::

## Webhooks

Fournil tells a workspace's chats when a ticket needs a person, when a budget is spent and when a forge
connection expires or fails. Owners and admins add up to 10 webhooks under *Settings*, for Slack,
Discord or Teams, where the URL is a Teams Workflows webhook's.

The URL is one the chat itself gives, or one on a host the operator's
[`webhook_hosts`](/reference/configuration/#webhook_hosts) names, for a compatible chat hosted
elsewhere. Fournil posts a first message there before saving it, and never shows it again: *Edit*
renames the webhook or takes a new URL. When a message does not go through, the page says why until one
does. Messages are [not retried](/architecture/components/#notifier): the ticket and the
history stay the reference.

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
| member | everything, transcripts and agents' messages included | nothing; opens [tickets](/use/tickets-from-your-agent/), as admins and owners do |
| viewer | the board, tickets, costs and history, without what agents wrote | nothing |

The last owner can neither leave nor be demoted. An instance admin reads no workspace it is not
a member of. Deleting a workspace removes its members' access, its model credentials, its forge
connections and its webhooks at once; Fournil then stops its runs and erases their mirrors, clones,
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
