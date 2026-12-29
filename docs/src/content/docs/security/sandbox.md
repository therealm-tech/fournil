---
title: Run sandbox
description: "What an agent can reach under the local, the Docker and the Kubernetes runner."
sidebar:
  order: 1
---

The agent runs where the runner puts it, with whatever its tools can reach from there. The
sandbox's first rule holds under every runner: **no forge credential enters it**. The agent's only
output is a git bundle that Fournil's publisher pushes, and the other repositories it reads are
mirrors fetched outside it (see [Runs](/architecture/runs/)). What else it reaches depends on the
runner, the operator's choice in the [configuration](/reference/configuration/#runner):

| | Local runner | Docker runner | Kubernetes runner |
| --- | --- | --- | --- |
| Runs as | a process of Fournil's host, as Fournil's account | a container of its own, an unprivileged user | a pod of its own, an unprivileged user of its own user namespace |
| An author's commands | processes next to pi | a [second container](#two-containers-for-an-author), without the run's tokens | a second container of the pod, without the run's tokens |
| Home | a directory of the run's own | the same, copied into the container | the same, copied into the pod |
| Environment | emptied, then the run's own variables | the container's own configuration, removed with it | the run's own Secret, deleted with the pod |
| Reads on disk | what Fournil's account reads, other runs and workspaces included | its own files only | its own files only |
| Model | through the gateway inside `fournil standalone`, with a token of the run's own | through `fournil gateway`, at the host's address on the runs' network, with a token of the run's own | through `fournil gateway`, with a token of the run's own |
| Network | what the host reaches | DNS, the model gateway's and the broker's ports and the internet, by the host's firewall | DNS, the model gateway's and the broker's ports and the internet, by NetworkPolicy |
| A boundary between runs and workspaces | no | yes | yes |

No run gets the workspace's model credential: it gets a token of its own, which reaches its own
model through the [model gateway](/architecture/model-gateway/), within its budget if it has one. Under the
local runner, though, the agent reads what Fournil's account reads, the model providers' private
key and the database included: the [threat model](/security/threat-model/) and the
[limitations](/security/limitations/) say what follows.

## Local runner

The local process runner runs the engine as a child process in a process group of its own, with an
emptied environment: `PATH`, the locale, the variables the operator passes through, and the engine's own, the
run's gateway token and broker token among them. The author's commands get what `mise` sets for the
repository's tools on top, when the host has mise: pi's own environment holds nothing of it, but the
commands inherit pi's. Its `HOME` is a directory of the run's own, so
nothing in the home of Fournil's account, its git configuration, SSH keys or CLI logins, is in reach
of the agent. What a run starts with is the operator's: the home starts as a copy of a template
directory, empty without one, and the variables the operator sets go over all the others, so an
operator shapes the agents' machine without a change to Fournil. Stopping a run stops the whole
group, and so whatever the agent started. When Fournil stops, it stops its children and leaves their
manifests without an end: the next scheduler resumes their sessions. It keeps a bare cache of every
repository it fetches; each run gets its own copy, from which the workspace is cloned, and its
directory is removed once the manifest is written. The fetch reads the workspace's credential from
its own environment, through a credential helper given on its command line, so the token is written
to no git configuration and no command line. Git runs without the configuration of Fournil's
account, which keeps its credential helpers, signing keys and hooks away from the agent, and commits
under the runner's own identity: through `GIT_CONFIG_GLOBAL` for Fournil's own git commands, through
the run's home for the agent's.

## Two containers for an author

Under the Docker and Kubernetes runners, an author's run has two containers: pi in one, from Fournil's
run image, and the commands its agent runs in the other, from the tools image.

```mermaid
flowchart TB
  runner["fournil runner"]
  subgraph run["an author's run, one network"]
    subgraph engine["pi's container: run image"]
      pi["pi<br/>gateway token, broker token"]
      shell["fournil-tools -c, pi's shell"]
    end
    files[("shared volume<br/>workspace, mirrors, socket")]
    subgraph tools["tools container: tools image"]
      server["fournil-tools serve"]
      commands["bash -c, each command<br/>the image's variables, no token"]
    end
  end
  runner -->|"exec: files in, engine, state out"| engine
  runner -->|"exec: preparation, bundle"| tools
  pi --> shell
  shell -->|"command and directory"| files
  files -->|"socket"| server
  server --> commands
  pi -->|"read, edit, write"| files
```

They share a volume, with the workspace, the mirrors and the commands' home, and the network, and nothing
else: not their processes, their variables nor their `/tmp`. pi's home and its state, its session and its settings, are in a volume the commands do not see, and pi's tokens are in its own container's environment alone. pi's binary can be run
there but not read, which has the kernel keep the environment of its process from every other, pi's own
file tools included. Both containers run under the same user, with the same confinement.

pi reads some of its files again during a run, and runs a credential of its `auth.json` that starts with `!` as
a command. Fournil writes that file, empty, with pi's settings and models, all read-only: the agent's `write`
and `edit` cannot have pi run anything next to the tokens.

pi takes `fournil-tools` for its shell. It passes the command and its directory, never pi's variables, to
the server in the other container, prints what the command prints and ends with its status. When pi
stops a command, the server kills what the command started. A server that stops is started again as long as its
container lives, and its commands end with it: the agent sees them fail with status 125.

The spec check and the reviewer run no command: their runs have pi's container alone, and nothing of the
repository runs for them.

### The tools image

An owner or an admin of the workspace chooses, for each repository it manages, what the commands of its
agents run in ([Workspaces](/use/workspaces/#the-tools-of-a-repository)): the operator's tools image, by default;
the same image with nothing the repository declares installed; or an image of the workspace's own. The
choice is in the database, where nothing a branch holds changes it. An image of the workspace's own is
pinned by its digest, and comes from a registry
[`allowed_hosts`](/reference/configuration/#allowed_hosts) names, which the runner checks again at each run.

The tools image is any Linux image that has:

- `bash`, which runs each command as `bash -c`, with the variables the image sets (`ENV`) and
  [`runner.env`](/reference/configuration/#runner);
- `git`, which the agent commits with and the runner bundles the commits with;
- optionally `fournil-prepare` on the `PATH`, a program Fournil runs once in the workspace before pi
  starts. When it fails, the run ends with `tools_unavailable` and the end of what it printed.

It needs nothing of Fournil's, and its libc does not matter. Fournil runs it as the user 65532 on a
read-only root filesystem, whatever `USER`, `ENTRYPOINT` and `CMD` it sets: the workspace, `HOME` and
`/tmp` are writable. `BASH_ENV` names a file bash reads before each command, not before the preparation.

Fournil's own, [tools-image](https://github.com/therealm-tech/fournil/tree/main/tools-image), has mise, git and
a C toolchain. Its preparation runs `mise install` in a repository with a `mise.toml`, and its `BASH_ENV`
evaluates `mise env` before each command.

## Docker runner

The Docker runner, [runner-docker](https://github.com/therealm-tech/fournil/tree/main/runner-docker), starts each run in a container of its own on
one host, through the Docker Engine API, which Podman also serves, at the Unix socket the
operator names, in the newest version of the API that both it and the engine know. It follows the Kubernetes runner's scheme, from the same image: the container's
first process sleeps until the run's deadline, after which the container ends and the engine
removes it whatever becomes of Fournil; the runner copies the run in as one archive through an
exec, prepares the repository's tools for an author, starts the engine through another exec, and
brings the bundle and the engine's state back with the same checks and the same caps. What the two runners share lives in
[runner-container](https://github.com/therealm-tech/fournil/tree/main/runner-container): the image's layout, the archive, the commands run in the
container and the engine driven through them, each runner giving only the way it starts a
command, starts the container and takes it down. A run container takes its variables from its own
configuration, mounts no file of the host and no volume but those of its run, which are removed with
it, and a tmpfs for `/tmp`, runs as an unprivileged user on a read-only root filesystem with every
capability dropped and no new privilege, within the memory, CPU and process limits the operator
sets, under the runtime the operator names, a sandboxing one such as gVisor's `runsc`. It sits on
a network of the operator's, which [runner-docker/firewall.sh](https://github.com/therealm-tech/fournil/blob/main/runner-docker/firewall.sh)
filters: a run reaches DNS, the model gateway and the broker on their ports, and the internet
outside the private, carrier-grade NAT, link-local and reserved ranges, and neither the host nor
another container of the network. A runner refuses to start when the image or the network is missing, when the
network has IPv6 addresses, which the firewall does not filter, or when a container it starts
there has one, or reaches a port Fournil opens on every address of its host, the host's SSH,
Docker API or database ports, the database, a cloud's metadata endpoint, or a second container
it starts listening beside it; every run's container passes the same check before anything is
copied in, so a firewall lost while Fournil runs fails the runs instead of exposing the host. A
run container writes no log on the host. Every container carries the
labels of its run and of the instance the operator names, and the runners remove those of their
instance whose run none of them follows, so instances sharing a host each name their own.

```mermaid
flowchart TB
  subgraph host["the Docker host"]
    runner["fournil runner"]
    socket["the engine's socket<br/>rootless Docker or Podman"]
    served["fournil gateway, fournil broker"]
    subgraph net["the runs' network, filtered by the host's firewall"]
      container["run container<br/>read-only root, no capability,<br/>runtime, limits, deadline"]
      hostaddr["the host's address on the network:<br/>the model gateway's and the broker's ports"]
    end
    db[("database, SSH, the engine's API")]
  end
  runner -->|"Docker Engine API"| socket
  socket -->|"create, exec: archive in, engine, bundle out"| container
  container -->|"model API, gateway token; MCP, broker token"| hostaddr
  hostaddr --> served
  container -->|"public IPv4 addresses only"| internet["internet"]
  container -.->|"refused by the firewall"| db
  container -.->|"refused by the firewall"| other["another run container"]
  container -.->|"refused by the firewall"| metadata["cloud metadata endpoint"]
```

## Kubernetes runner

```mermaid
flowchart TB
  subgraph cluster["cluster"]
    subgraph fns["Fournil's namespace"]
      runner["fournil runner<br/>service account: role in the run namespace"]
      svc["fournil broker<br/>its Service"]
      gw["fournil gateway<br/>its Service"]
    end
    subgraph runs["run namespace: nothing but run pods"]
      pod["run pod<br/>read-only root, no capability,<br/>RuntimeClass, deadline"]
      secret["the run's Secret<br/>gateway token, broker token"]
    end
    api["API server, kubelet"]
  end
  runner -->|"exec: archive in, engine, bundle out"| pod
  secret -->|"environment"| pod
  pod -->|"MCP, broker token"| svc
  pod -->|"model API, gateway token"| gw
  gw -->|"the workspace's credential"| provider["model provider"]
  pod -->|"DNS"| dns["cluster DNS"]
  pod -->|"public addresses only"| internet["internet"]
  pod -.->|"refused by NetworkPolicy"| api
  pod -.->|"refused by NetworkPolicy"| metadata["cloud metadata endpoint"]
```

The Kubernetes runner,
[runner-kubernetes](https://github.com/therealm-tech/fournil/tree/main/runner-kubernetes), lays each
run out the same way, then starts it in a pod of its own, in a namespace that holds nothing but run
pods. The pod's first process sleeps; the runner copies the run's directory in, the ticket's
repository, the workspace, the mirrors, the home and the engine's state, as one archive through
`exec`, prepares the repository's tools for an author, then starts the engine
through another `exec`, whose output it reads as the local runner reads a child's. The engine there
is the image's pi; the binary `[runner.local.pi]` names still lists the models and their prices at
start-up. The engine's variables, the run's gateway token and broker token among them, come from a
Secret of the run's own, which the pod owns, so that the cluster deletes it with the pod: the pod
mounts no other Secret, no service account token, no host path and no volume but empty
directories of the configured size, runs as an unprivileged user of a user namespace of its own on a
read-only root filesystem with every capability dropped, under the `RuntimeClass` the operator
names, a sandboxing runtime such as gVisor, and is killed by the cluster past its deadline whatever
becomes of Fournil. When the engine ends, the runner kills whatever it and the agent's commands left, the pod makes a bundle
of the agent's commits, and the runner fetches it into the run's copy of the ticket's repository
once it reads as a git bundle, objects checked, and bundles from there as the local runner does; it
copies the engine's state back, extracting regular files and directories only, then deletes the pod.
Every command the runner runs in a pod has a deadline and a cap on what it prints, past which its
connection is dropped rather than drained, and the engine's lines and logs are capped too: nothing
an agent writes holds Fournil up or fills its memory. What a run leaves is capped as well, not what
all the runs leave together ([Limitations](/security/limitations/)).

### Network

A NetworkPolicy of the run namespace, in
[runner-kubernetes/manifests](https://github.com/therealm-tech/fournil/tree/main/runner-kubernetes/manifests), lets a run pod reach DNS, the broker
and the model gateway on their ports, and the internet outside the private, carrier-grade NAT and
link-local ranges, and nothing reach it. Two others admit the run pods alone to the pods of
`fournil gateway` and `fournil broker`, on their port. A runner refuses to start when no policy of the
namespace selects the run pods both ways, or when a run pod it starts there reaches the API server, its
node's kubelet or API port, or a cloud's metadata endpoint. Every run pod waits until it reaches none of
them before anything is copied in, since a CNI applies a policy to a new pod some time after it starts,
and a pod still reaching one after thirty seconds fails its run. The runners delete the run pods and
Secrets whose run none of them follows, so a run namespace serves one instance.
The runner reaches the API with its pod's service account, and needs no more than the role of the same
directory grants in the run namespace.

[deploy/kubernetes/base](https://github.com/therealm-tech/fournil/tree/main/deploy/kubernetes/base) holds
the policies of Fournil's own pods. No connection reaches one unless a policy admits it. The broker and
the model gateway, which the runs reach, call DNS and the database's port of any address, and the
gateway port 443 too, for the model providers; the other components call any address; none calls a
cloud's metadata endpoint. In the Docker Compose mode, [nothing limits what the services
call](/security/limitations/).

[Docker Compose](/modes/docker-compose/) and
[Kubernetes](/modes/kubernetes/) say how to set each one up.
