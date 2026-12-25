---
title: Forges
description: "How Fournil speaks to GitHub and GitLab."
sidebar:
  order: 6
---

A forge adapter speaks to one GitHub or GitLab instance behind one port shaped by what Fournil does,
not by either API: list ready issues, set a ticket's state, open a change request, read its CI and
review status, merge, list repositories. The GitHub adapter authenticates as a GitHub App; the
GitLab adapter as a bot account with a project or group access token. The operator names each forge;
every repository is a forge and a path, and the binary routes each call to the adapter of its forge.

```mermaid
flowchart TB
  subgraph fournil["fournil standalone, fournil mcp"]
    callers["puller, scheduler, publisher,<br/>MCP server"] -->|"Forge port:<br/>Fournil's verbs"| router["route by the repository's forge"]
  end
  router --> gh["forge-github<br/>GitHub App, installation tokens"]
  router --> gl["forge-gitlab<br/>access token"]
  gh -->|"REST, ETag, 304 not counted"| github["GitHub or<br/>GitHub Enterprise Server"]
  gl -->|"REST over https, ETag"| gitlab["GitLab instance"]
```

Each forge is a [`[forges.<name>]`](/reference/configuration/#forgesname) section of the
configuration.

## GitHub

The GitHub adapter, [forge-github](https://github.com/therealm-tech/fournil/tree/main/forge-github), signs a short-lived JWT with the app's key,
finds the app's installation on each repository owner, and mints an installation token it renews
five minutes before it expires. Every read carries the `ETag` of its last answer, and GitHub does
not count a `304 Not Modified` against the rate limit. GitHub has no scoped labels, so the adapter
keeps a ticket's `fournil::*` label single: it adds the new one before removing the old, since an
issue left with none in between reads as cancelled, and an issue carrying several, such as `ready`
added by a person over `needs-human`, is in the state labelled last according to its timeline.
Bots, Fournil's own app included, never count as maintainers. A commit whose branch requires a
check that has not reported yet is pending, not without CI: GitHub registers the workflows of a
push a moment after it. Enabling auto-merge on a pull request with nothing left to wait for
merges it directly, since GitHub refuses auto-merge then. Both calls name the approved commit,
`expectedHeadOid` for auto-merge and `sha` for the merge, and GitHub refuses another head.

## GitLab

The GitLab adapter, [forge-gitlab](https://github.com/therealm-tech/fournil/tree/main/forge-gitlab), sends its access token on every request and
refuses an instance not served over HTTPS. Every read carries the `ETag` of its last answer and
reuses that answer on a `304 Not Modified`. Scoped labels exist only on GitLab's paid tiers, so
setting a state removes the other `fournil::*` labels in the same call. A reporter counts as a
triager and a developer as a writer, and who applied `fournil::ready` comes from the issue's label
events. The required check is "Pipelines must succeed". A commit's CI is its latest branch or merge
request pipeline, never a tag's, and a merge request whose head has no pipeline yet is pending as
long as the repository defines a CI. An "is blocked by" link counts as a `Depends-on:` entry.
GitLab issues have no "not planned" close reason: an issue closed as a duplicate or moved to
another project stands for it. Auto-merge is merge when the pipeline succeeds, or the merge train
on a project that has one, and both calls send the approved commit as `sha`, which GitLab refuses
when the head moved. Turning it off also takes the merge request off its train; the adapter calls
`cancel_merge_when_pipeline_succeeds`, deprecated since GitLab 19.5, because older instances have no
other, and reads the answer's `status`, since GitLab reports a refusal with a `201`. A merge
request from a fork reusing a `fournil/*` branch name is ignored.
