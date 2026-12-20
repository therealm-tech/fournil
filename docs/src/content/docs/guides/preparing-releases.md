---
title: Prepare a repository for its releases
description: "What a repository needs for Fournil to release it."
sidebar:
  order: 10
---

Fournil makes the release commit, the tag and the forge release; your CI builds and publishes the
artifacts. For that, the repository needs:

- a CI job started by the tag `v<version>` that builds the artifacts and adds them to the existing
  release, `gh release upload v1.2.0 dist/*` on GitHub for instance, rather than creating one;
- optionally, its own release skill under `.agents/skills/`, or a word in its `AGENTS.md`, saying
  how it releases: the agents read neither `.claude/skills/` nor, beside an `AGENTS.md`, a
  `CLAUDE.md`. Without one, the agent follows the
  [fournil-release](https://github.com/therealm-tech/fournil/blob/main/skills/fournil-release/SKILL.md) skill: it bumps the version with the
  ecosystem's standard tool, regenerates the lockfiles, updates `CHANGELOG.md` when there is one and
  runs the tests. Copy that skill into the repository to adapt it.

The release note is in the release pull request, between two markers: what is there when you merge
it is what gets published.

How a closed milestone becomes a release is in [Releases](/architecture/releases/).
