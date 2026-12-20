# Architecture

How Fournil is built, as a map from the code to its design. The design itself, with its diagrams,
trade-offs, invariants and threat model, is on the documentation site:
**[fournil.therealm.tech/architecture](https://fournil.therealm.tech/architecture/overview/)**.
What Fournil does and how to run it are in the [README](README.md).

## Overview

Fournil is a reconciler. On every tick it reads the issues, milestones and pull requests of the
repositories it manages, on GitHub and GitLab forges, decides the next step of each ticket, and
takes it. The forges are the source of truth for the state of the work. A coding agent writes the
code in a sandbox that holds no forge credential; Fournil publishes what the agent wrote, has
another agent review it, merges it when the gates pass, and ships a release when a milestone
closes.

## Crates

The code is a Cargo workspace: one crate for the domain, and one crate per component and per
adapter. Components talk to each other only through events and the ports the domain defines, so
any of them can move to its own process without touching the others.

| Crate | Role | Design |
| --- | --- | --- |
| [domain](domain/) | events, the ticket lifecycle, the ports, the configuration | [Ticket lifecycle](https://fournil.therealm.tech/architecture/ticket-lifecycle/), [State and events](https://fournil.therealm.tech/architecture/state-and-events/) |
| [fournil](fournil/) | the binary: `run`, `ui`, `mcp`, `messages` | [Overview](https://fournil.therealm.tech/architecture/overview/) |
| [puller](puller/) | reads the forges into observations | [Components](https://fournil.therealm.tech/architecture/components/#puller) |
| [scheduler](scheduler/) | decides each ticket's next step | [Components](https://fournil.therealm.tech/architecture/components/#scheduler) |
| [publisher](publisher/) | pushes, opens and merges pull requests, publishes releases | [Components](https://fournil.therealm.tech/architecture/components/#publisher), [Releases](https://fournil.therealm.tech/architecture/releases/) |
| [reviewer](reviewer/) | has an agent review a change | [Components](https://fournil.therealm.tech/architecture/components/#reviewer) |
| [notifier-webhook](notifier-webhook/) | posts to Slack, Discord and Teams | [Components](https://fournil.therealm.tech/architecture/components/#notifier) |
| [runner-local](runner-local/) | runs agents as processes of the host | [Runs](https://fournil.therealm.tech/architecture/runs/), [Run sandbox](https://fournil.therealm.tech/architecture/sandbox/) |
| [runner-container](runner-container/) | what the Docker and Kubernetes runners share: the image's layout, the archive, the engine driven through commands | [Run sandbox](https://fournil.therealm.tech/architecture/sandbox/#docker-runner) |
| [runner-docker](runner-docker/) | runs agents in containers of their own on a Docker or Podman host | [Run sandbox](https://fournil.therealm.tech/architecture/sandbox/#docker-runner) |
| [runner-kubernetes](runner-kubernetes/) | runs agents in pods of their own | [Run sandbox](https://fournil.therealm.tech/architecture/sandbox/#kubernetes-runner) |
| [engine-pi](engine-pi/) | drives the pi coding agent | [Runs](https://fournil.therealm.tech/architecture/runs/#engine) |
| [broker](broker/) | lets the agents of a project share facts | [Broker](https://fournil.therealm.tech/architecture/broker/) |
| [forge-github](forge-github/) | the GitHub adapter | [Forges](https://fournil.therealm.tech/architecture/forges/#github) |
| [forge-gitlab](forge-gitlab/) | the GitLab adapter | [Forges](https://fournil.therealm.tech/architecture/forges/#gitlab) |
| [artifact-store-local](artifact-store-local/) | bundles, manifests and transcripts on disk | [Runs](https://fournil.therealm.tech/architecture/runs/#artifact-store) |
| [event-log-jsonl](event-log-jsonl/) | the append-only event log | [State and events](https://fournil.therealm.tech/architecture/state-and-events/#the-event-log) |
| [store-postgres](store-postgres/) | accounts, workspaces, providers, profiles, the instance lock | [Workspaces](https://fournil.therealm.tech/architecture/workspaces/), [Sign-in and tokens](https://fournil.therealm.tech/architecture/sign-in/) |
| [mcp](mcp/) | creates tickets for a person's own agent | [Components](https://fournil.therealm.tech/architecture/components/#mcp-server-fournil-mcp) |
| [ui](ui/) | the web UI and its public API | [Web UI](https://fournil.therealm.tech/architecture/web-ui/) |

The pages of the site live in [docs/src/content/docs/](docs/src/content/docs/), next to the code
they describe: a change to the design updates its page in the same pull request.
