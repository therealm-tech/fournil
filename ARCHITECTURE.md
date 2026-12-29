# Architecture

How Fournil is built, as a map from the code to its design. The design itself, with its diagrams,
trade-offs, invariants and threat model, is on the documentation site:
**[therealm-tech.github.io/fournil](https://therealm-tech.github.io/fournil/architecture/overview/)**.
What Fournil does and how to run it are in the [README](README.md).

## Overview

Fournil is a reconciler. On every tick it reads the issues and pull requests of the
repositories it manages, on GitHub and GitLab forges, decides the next step of each ticket, and
takes it. The forges are the source of truth for the state of the work. A coding agent writes the
code in a sandbox that holds no forge credential; Fournil publishes what the agent wrote, has
another agent review it, and merges it when the gates pass. A ticket runs on its `fournil::ready`
label alone, the most urgent first by its repository's priority labels, then the longest ready.

## Crates

The code is a Cargo workspace: one crate for the domain, and one crate per component and per
adapter. Components talk to each other only through events and the ports the domain defines, so
any of them can move to its own process without touching the others.

| Crate | Role | Design |
| --- | --- | --- |
| [domain](domain/) | events, the ticket lifecycle, the ports, the configuration | [Ticket lifecycle](https://therealm-tech.github.io/fournil/workflow/ticket-lifecycle/), [State and events](https://therealm-tech.github.io/fournil/architecture/state-and-events/) |
| [fournil](fournil/) | the binary: every component in one process, `standalone`, or a command each, `controller`, `puller`, `scheduler`, `publisher`, `runner`, `gateway`, `broker`, `ui`; and `mcp`, `migrate`, `key-pair`, `messages`, `events` | [Overview](https://therealm-tech.github.io/fournil/architecture/overview/) |
| [puller](puller/) | reads the forges into observations | [Components](https://therealm-tech.github.io/fournil/architecture/components/#puller) |
| [scheduler](scheduler/) | decides each ticket's next step | [Components](https://therealm-tech.github.io/fournil/architecture/components/#scheduler) |
| [publisher](publisher/) | pushes, opens and merges pull requests | [Components](https://therealm-tech.github.io/fournil/architecture/components/#publisher) |
| [reviewer](reviewer/) | the run that has an agent review a change | [Components](https://therealm-tech.github.io/fournil/architecture/components/#reviewer) |
| [notifier-webhook](notifier-webhook/) | posts to Slack, Discord and Teams | [Components](https://therealm-tech.github.io/fournil/architecture/components/#notifier) |
| [runner-local](runner-local/) | runs agents as processes of the host | [Runs](https://therealm-tech.github.io/fournil/architecture/runs/), [Run sandbox](https://therealm-tech.github.io/fournil/security/sandbox/) |
| [runner-container](runner-container/) | what the Docker and Kubernetes runners share: the image's layout, the archive, the engine driven through commands | [Run sandbox](https://therealm-tech.github.io/fournil/security/sandbox/#docker-runner) |
| [runner-docker](runner-docker/) | runs agents in containers of their own on a Docker or Podman host | [Run sandbox](https://therealm-tech.github.io/fournil/security/sandbox/#docker-runner) |
| [runner-kubernetes](runner-kubernetes/) | runs agents in pods of their own | [Run sandbox](https://therealm-tech.github.io/fournil/security/sandbox/#kubernetes-runner) |
| [tools-exec](tools-exec/) | the relay that runs an agent's commands in the tools container, `fournil-tools` | [Run sandbox](https://therealm-tech.github.io/fournil/security/sandbox/#two-containers-for-an-author) |
| [engine-pi](engine-pi/) | drives the pi coding agent | [Runs](https://therealm-tech.github.io/fournil/architecture/runs/#engine) |
| [gateway](gateway/) | opens the runs' model credentials, takes each run's token and counts what it uses, on leases in the database | [Model gateway](https://therealm-tech.github.io/fournil/architecture/model-gateway/) |
| [broker](broker/) | lets the agents of a project share facts | [Broker](https://therealm-tech.github.io/fournil/architecture/broker/) |
| [forge-github](forge-github/) | the GitHub adapter | [Forges](https://therealm-tech.github.io/fournil/architecture/forges/#github) |
| [forge-gitlab](forge-gitlab/) | the GitLab adapter | [Forges](https://therealm-tech.github.io/fournil/architecture/forges/#gitlab) |
| [store-postgres](store-postgres/) | the migrations, each component's role and grants, accounts, workspaces, providers, forge connections, profiles, the instance lock, the event log, the artifact store: manifests, bundles and transcripts | [Database roles](https://therealm-tech.github.io/fournil/architecture/components/#database-roles), [State and events](https://therealm-tech.github.io/fournil/architecture/state-and-events/#the-event-log), [Runs](https://therealm-tech.github.io/fournil/architecture/runs/#artifact-store), [Workspaces](https://therealm-tech.github.io/fournil/workflow/workspaces/), [Sign-in and tokens](https://therealm-tech.github.io/fournil/security/sign-in/) |
| [mcp](mcp/) | the MCP server a person's own agent opens tickets through, over the public API; its instructions are [skills/fournil-tickets](skills/fournil-tickets/SKILL.md) | [Tickets opened through the API](https://therealm-tech.github.io/fournil/architecture/components/#tickets-opened-through-the-api) |
| [ui](ui/) | the web UI and its public API | [Web UI](https://therealm-tech.github.io/fournil/architecture/web-ui/) |

## Deployments

Fournil runs in one process, in a container per component on one host, or in pods with several
replicas of each. [What runs where](https://therealm-tech.github.io/fournil/architecture/what-runs-where/)
draws the three, and says what each process holds.

| Directory | Deploys |
| --- | --- |
| [deploy/docker-compose](deploy/docker-compose/) | each component in a container, with its own secrets, the runs' firewall and PostgreSQL |
| [deploy/kubernetes](deploy/kubernetes/) | each component in pods, with its own Secret and NetworkPolicies, on the namespace of the runs that [runner-kubernetes/manifests](runner-kubernetes/manifests/) holds |

The pages of the site live in [docs/src/content/docs/](docs/src/content/docs/), next to the code
they describe: a change to the design updates its page in the same pull request.
