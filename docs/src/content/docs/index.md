---
title: Fournil
description: A software factory that runs coding agents through your tickets and ships a release when a milestone closes.
template: splash
hero:
  tagline: Coding agents work through your tickets, and a closed milestone ships a release.
  image:
    file: ../../../../assets/logo.svg
---

You discuss a change with an AI, which turns it into tickets attached to a milestone. Fournil
watches the tickets and takes them one by one: a coding agent implements each one, the change is
reviewed, then merged. When a milestone closes, an agent makes the release commit and writes the
release note, which Fournil checks against the merged pull requests and puts in the release pull
request; once a person has read it and merged it, Fournil tags it and publishes the release with
that note.

```mermaid
flowchart LR
  person["a person"] -->|"labels an issue fournil::ready"| forge["GitHub or GitLab"]
  forge -->|"polled"| fournil["fournil run"]
  fournil -->|"spec check, author, reviewer"| agents["coding agents, in a sandbox"]
  agents -->|"a git bundle"| fournil
  fournil -->|"pull request, auto-merge"| forge
  forge -->|"milestone closed"| fournil
  fournil -->|"release pull request, then tag and release"| forge
  team["the team"] -->|"browser or API"| ui["fournil ui"]
  ui -->|"reads"| fournil
```

## Where to start

- **Running an instance**: [Deploy Fournil](/guides/deploy/), then
  [serve the web UI](/guides/web-ui/) and [create a workspace](/guides/workspaces/).
- **Using one**: [follow the tickets](/guides/tickets/),
  [write tickets from your agent](/guides/tickets-from-your-agent/), and
  [prepare a repository for its releases](/guides/preparing-releases/).
- **Understanding it**: the [overview](/architecture/overview/) places every component, and the
  [ticket lifecycle](/architecture/ticket-lifecycle/) follows a ticket from the label to the merge.
- **Looking something up**: every [configuration key](/reference/configuration/) and
  [command-line option](/reference/command-line/).

The source is on [GitHub](https://github.com/therealm-tech/fournil), and the whole site is also
available to a model as [`llms.txt`](/llms.txt).
