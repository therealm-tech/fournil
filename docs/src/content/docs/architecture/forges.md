---
title: Forges
description: "How Fournil speaks to GitHub and GitLab."
sidebar:
  order: 6
---

A forge adapter speaks to one GitHub or GitLab instance behind one port shaped by what Fournil does,
not by either API: list ready issues, set a ticket's state, open a change request, read its CI and
review status, merge, list repositories. An adapter is built from the
credential of one [forge connection](/workflow/forge-connections/) of a workspace: a GitHub App or a
fine-grained token for GitHub, an access token for GitLab. A repository is named by its forge's
address and its path, `github.com:acme/shop`, and every call about it goes through the connection it
is attached through.

```mermaid
flowchart TB
  subgraph fournil["fournil standalone"]
    callers["puller, scheduler, publisher"] -->|"Forge port:<br/>Fournil's verbs"| router["route by the connection<br/>the repository is attached through"]
    db[("database:<br/>connections, repositories")] -->|"read before each pass"| router
  end
  router --> gh["forge-github, one per connection<br/>GitHub App or fine-grained token"]
  router --> gl["forge-gitlab, one per connection<br/>access token"]
  gh -->|"REST, ETag, 304 not counted"| github["github.com"]
  gl -->|"REST over https, ETag"| gitlab["GitLab instance"]
```

The puller and the scheduler each read these routes from the database as their pass starts, and keep
them until it ends: a repository attached or detached, or a token renewed, counts from the next pass,
without a restart. A connection marked unusable, whose credential does not open, or whose GitLab instance
[`allowed_hosts`](/reference/configuration/#allowed_hosts) does not name, serves no repository, and
Fournil logs why. The publisher reads the routes before each command, and keeps them until the
command ends.

## GitHub

The GitHub adapter, [forge-github](https://github.com/therealm-tech/fournil/tree/main/forge-github), sends a
fine-grained token as it is; for a GitHub App, it signs a short-lived JWT with the app's key, finds
the app's installation on each repository owner, and mints an installation token it renews
five minutes before it expires. Every read carries the `ETag` of its last answer, and GitHub does
not count a `304 Not Modified` against the rate limit. GitHub has no scoped labels, so the adapter
keeps a ticket's `fournil::*` label single: it adds the new one before removing the old, since an
issue left with none in between reads as cancelled, and an issue carrying several, such as `ready`
added by a person over `needs-human`, is in the state labelled last according to its timeline.
Who edited an issue's body comes from the GraphQL API, which counts each request: one covers fifty
issues of a repository. Bots, Fournil's own app included, never count as maintainers. A commit whose branch requires a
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
events. Who edited the title or the description comes from the notes GitLab leaves on the issue, a
ticked checkbox included. The required check is "Pipelines must succeed". A commit's CI is its latest branch or merge
request pipeline, never a tag's, and a merge request whose head has no pipeline yet is pending as
long as the repository defines a CI. An "is blocked by" link counts as a `Depends-on:` entry.
GitLab issues have no "not planned" close reason: an issue closed as a duplicate or moved to
another project stands for it. Auto-merge is merge when the pipeline succeeds, or the merge train
on a project that has one, and both calls send the approved commit as `sha`, which GitLab refuses
when the head moved. Turning it off also takes the merge request off its train; the adapter calls
`cancel_merge_when_pipeline_succeeds`, deprecated since GitLab 19.5, because older instances have no
other, and reads the answer's `status`, since GitLab reports a refusal with a `201`. A merge
request from a fork reusing a `fournil/*` branch name is ignored.
