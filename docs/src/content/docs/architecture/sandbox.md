---
title: Run sandbox
description: "What an agent can reach under the local and the Kubernetes runner."
sidebar:
  order: 5
---

The agent runs where the runner puts it, with whatever its tools can reach from there. The
sandbox's first rule holds under both runners: **no forge credential enters it**. The agent's only
output is a git bundle that Fournil's publisher pushes, and the other repositories it reads are
mirrors fetched outside it (see [Runs](/architecture/runs/)). What else it reaches depends on the
runner, the operator's choice in the [configuration](/reference/configuration/#runnerkubernetes):

| | Local runner | Kubernetes runner |
| --- | --- | --- |
| Runs as | a process of Fournil's host, as Fournil's account | a pod of its own, an unprivileged user of its own user namespace |
| Home | a directory of the run's own | the same, copied into the pod |
| Environment | emptied, then the run's own variables | the run's own Secret, deleted with the pod |
| Reads on disk | what Fournil's account reads, other runs and workspaces included | its own files only |
| Network | what the host reaches | DNS, the broker's port and the internet, by NetworkPolicy |
| A boundary between runs and workspaces | no | yes |

The run's own agent reads its model credential under both: the [threat model](/architecture/threat-model/)
and the [limitations](/architecture/limitations/) say what follows.

```mermaid
flowchart LR
  subgraph cluster["cluster"]
    subgraph fns["Fournil's namespace"]
      fournil["fournil run<br/>service account: role in the run namespace"]
      svc["broker Service"]
    end
    subgraph runs["run namespace: nothing but run pods"]
      pod["run pod<br/>read-only root, no capability,<br/>RuntimeClass, deadline"]
      secret["the run's Secret<br/>model credential, broker token"]
    end
    api["API server, kubelet"]
  end
  fournil -->|"exec: archive in, engine, bundle out"| pod
  secret -->|"environment"| pod
  pod -->|"MCP, run token"| svc
  pod -->|"DNS"| dns["cluster DNS"]
  pod -->|"public addresses only"| internet["internet, model provider"]
  pod -.->|"refused by NetworkPolicy"| api
  pod -.->|"refused by NetworkPolicy"| metadata["cloud metadata endpoint"]
```

## Local runner

The local process runner runs the engine as a child process in a process group of its own, with
an emptied environment: `PATH`, the locale, for the author and the releaser what `mise` sets for
the repository's tools and where mise keeps them, the variables the operator passes through, and
the engine's own, the run's model credential and broker token among them. Its `HOME` is a
directory of the run's own, so nothing in the home of Fournil's account, its git configuration,
SSH keys or CLI logins, is in reach of the agent. What a run starts with is the
operator's: the home starts as a copy of a template directory, empty without one, and the
variables the operator sets go over all the others, so an operator shapes the agents' machine
without a change to Fournil. Stopping a run stops the whole
group, and so whatever the agent started. When Fournil stops, it stops its children and leaves
their manifests without an end: the next scheduler resumes their sessions. It keeps a bare cache
of every repository it fetches; each run gets its own copy, from which the workspace is cloned,
and its directory is removed once the manifest is written. The fetch reads the operator's
credential from its own environment, through a credential helper given on its command line, so
the token is written to no git configuration and no command line. Git runs without the
configuration of Fournil's account, which keeps its credential helpers, signing keys and hooks
away from the agent, and commits under the runner's own identity: through `GIT_CONFIG_GLOBAL`
for Fournil's own git commands, through the run's home for the agent's.

## Kubernetes runner

The Kubernetes runner, [runner-kubernetes](https://github.com/therealm-tech/fournil/tree/main/runner-kubernetes), lays each run out the same way,
then starts it in a pod of its own, in a namespace that holds nothing but run pods. The pod's
first process sleeps; the runner copies the run's directory in, the ticket's repository, the
workspace, the mirrors, the home and the engine's state, as one archive through `exec`, installs
the repository's tools with mise there for the author and the releaser, then starts the engine
through another `exec`, whose output it reads as the local runner reads a child's. The engine
there is the image's pi; the binary `[runner.local.pi]` names still lists the models and their
prices at start-up. The engine's variables, the run's model credential and broker token among
them, come from a Secret of the run's own, which the pod owns, so that the cluster deletes it
with the pod: the pod mounts no
other Secret, no service account token, no host path and no volume but two empty directories of
the configured size, runs as an unprivileged user of a user namespace of its own on a read-only
root filesystem with every capability dropped, under the `RuntimeClass` the operator names, a
sandboxing runtime such as gVisor, and is killed by the cluster past its deadline whatever
becomes of Fournil. When the engine ends, the runner kills whatever it left, the pod makes a
bundle of the agent's commits, and the runner fetches it into the run's copy of the ticket's
repository once it reads as a git bundle, objects checked, and bundles from there as the local
runner does; it copies the engine's state back, extracting regular files and directories only,
then deletes the pod. Every command the runner runs in a pod has a deadline and a cap on what it
prints, past which its connection is dropped rather than drained, and the engine's lines and
logs are capped too: nothing an agent writes holds Fournil up or fills its memory or its disk.
### Network

A NetworkPolicy of the run namespace, in
[runner-kubernetes/manifests](https://github.com/therealm-tech/fournil/tree/main/runner-kubernetes/manifests), lets a run pod reach DNS, the broker
on its port, and the internet outside the private, carrier-grade NAT and link-local ranges, and
nothing reach it. `fournil run` refuses to start when no policy of the namespace selects the run
pods both ways, or when a run pod it starts there reaches the API server, its node's kubelet or
API port, or a cloud's metadata endpoint. Every run pod waits until it reaches none of them before
anything is copied in, since a CNI applies a policy to a new pod some time after it starts, and
a pod still reaching one after thirty seconds fails its run; it deletes the run pods and Secrets a previous
instance left there, since their runs died with it, so a run namespace serves one instance.
The runner reaches the API with the cluster's service account, or the kubeconfig
the operator names, and needs no more than the role of the same directory grants in the run
namespace.

[Isolate the runs in Kubernetes](/guides/kubernetes-runner/) says how to set it up.
