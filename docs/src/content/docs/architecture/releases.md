---
title: Releases
description: "How a closed milestone becomes a tagged, published release."
sidebar:
  order: 13
---

A repository a Fournil project manages releases through Fournil when a milestone closes. The
repository itself has to build and publish its artifacts from the tag:
[Prepare a repository for its releases](/guides/preparing-releases/) says what it needs.

Milestones and versions belong to each repository: a release never waits on another repository.
A release is triggered by a milestone being closed, and nothing else:

- with [`auto_release`](/reference/configuration/#projectsrepositories) on, Fournil closes the repository's active milestone itself once it has at
  least one closed issue and no open one (a ticket's issue closes when its pull request merges),
  CI green or absent on the head of the default branch, and it has stayed complete for a grace
  delay, counted from the tick that first found it so;
- with `auto_release` off, a person closes it.

The milestone's title is the version, and must be valid semver. Fournil makes the release commit
and the note, a person merges them, and the repository's own CI builds and publishes the
artifacts from the tag:

```mermaid
sequenceDiagram
  participant F as forge
  participant P as publisher
  participant R as runner + releaser
  participant A as artifact store
  actor M as maintainer

  F-->>P: milestone 1.2.0 closed, no tag v1.2.0
  P->>F: pull requests merged since v1.1.0
  P->>R: release run at the default head, with those pull requests
  R->>R: bump, lockfiles, changelog, tests, commit
  R->>A: bundle of the release commit
  R-->>P: the note
  P->>P: check the note against the pull requests
  P->>A: fetch bundle
  P->>F: push fournil/release-1.2.0, open the release pull request with the note
  F-->>M: CI, then review of the commit and the note
  M->>F: edit the note if need be, merge
  F-->>P: merged, merge commit
  P->>F: tag v1.2.0 on the merge commit, publish the release with the note
  F-->>F: the repository's CI builds from the tag, adds its artifacts to the release
```

1. The publisher lists the pull requests merged since the previous release's tag, and the runner
   runs the releaser with them, in the background, so that a tick never waits for it. The
   releaser follows the repository's own release skill, or what its `AGENTS.md` says about
   releasing, and otherwise the default instructions compiled into the binary,
   [fournil-release](https://github.com/therealm-tech/fournil/blob/main/skills/fournil-release/SKILL.md): bump the version with the ecosystem's
   own tool, regenerate the lockfiles and whatever derives from the version, add the
   `CHANGELOG.md` entry when the repository keeps one, run the tests, and commit. A repository
   with nothing to bump, a Go module or documentation, gets an empty commit, so that every
   release goes through the same pull request. It tags nothing and pushes nothing.
2. The releaser ends with a note: sections from a fixed list (breaking changes, features, fixes,
   dependencies, other), and in each, lines of plain text that each cite the pull requests they
   come from. The publisher checks it mechanically: every line cites at least one pull request,
   every pull request it cites is one of the release's, and every one of the release's is
   cited. It then renders the note itself, each line followed by the links of its pull requests.
   A note that does not check out is set aside for one listing the pull requests by title,
   under the section of their labels, and the pull request says why: the note never stops a
   release. The `release_pull_request.opened` event records which note it was and why, since a
   person may edit the body.
3. The publisher pushes the commit to `fournil/release-<version>` and opens the release pull
   request, the note in its body between two markers. It goes through CI and the forge's own
   rules like any pull request; Fournil never enables auto-merge on it, and a person reviews the
   commit and the note, edits the note if need be, and merges it.
4. Once it is merged, the publisher creates the tag `v<version>` on the merge commit and the forge
   release in one call, with the note found between the markers of the pull request's body as it
   stands then. A body whose markers a person removed gets the note of the pull requests merged
   since the previous tag, by title, the release pull request left out.
5. The tag starts the repository's own publication: its CI builds the artifacts and adds them
   to the release Fournil published.

```mermaid
stateDiagram-v2
  state "milestone closed, no tag" as closed
  state "release run" as running
  state "release pull request open" as open
  state "merged" as merged
  state "tagged and published" as published
  state "stuck" as stuck
  [*] --> closed
  closed --> running : no release pull request
  running --> open : note checked, commit pushed
  running --> stuck : failed, out of budget or time, nothing committed
  open --> merged : a person merges
  open --> stuck : closed unmerged
  merged --> published : tag on the merge commit, forge release with the note
  published --> [*]
```

Every step is read again from the forge on each tick: a tag `v<version>` that exists means the
release is done, an open release pull request means a person has yet to merge it, a merged one
means the tag is next, and no pull request means the releaser runs. That makes the release
resumable after a crash at any point: a release run lost with Fournil runs again, from the start.

A repository releases its closed milestones one at a time, lowest version first, starting above
the highest version already tagged. Each of the following stops a release and emits
`MilestoneStuck`, once per run of Fournil, leaving the milestone as the person left it: a
milestone closed with open issues, a release pull request closed unmerged, and a release run that
fails, runs out of budget or time, or commits nothing, which runs again only after Fournil
restarts.
