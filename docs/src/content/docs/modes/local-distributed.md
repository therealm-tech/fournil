---
title: Local distributed
description: "Fournil on one host, each run in a container of its own, on Docker or Podman."
sidebar:
  order: 2
---

In this mode `fournil run` runs on one host, as in [local standalone](/modes/local-standalone/),
but `[runner.docker]` starts each run in a container of its own on that host. A run container mounts nothing of the host, runs unprivileged
on a read-only root filesystem within memory, CPU and process limits, on a network the host's
firewall filters: it reaches DNS, the model gateway, the broker and the internet, but neither Fournil's host, nor its
database, nor another run. An instance that several teams share and that has no Kubernetes
cluster uses this runner ([Run sandbox](/security/sandbox/#docker-runner)).

Fournil runs on the Docker host and talks to the engine's API through its socket. The steps
below run on the host, Linux with `iptables`, from a clone of the repository.

:::caution[A rootful socket is root on the host]
Whoever holds the socket of a Docker running as root is root on the host: prefer
[rootless Docker](https://docs.docker.com/engine/security/rootless/) or
[Podman](https://podman.io)'s socket, under an account other than Fournil's, so that a run
escaping its container gets neither Fournil's files nor root.
:::

1. Build the run image on the host:

   ```sh
   docker build --file runner-kubernetes/Dockerfile --tag fournil-run:1.10.0 .
   ```

2. Create the runs' network, IPv4 only, its bridge named and its containers kept apart:

   ```sh
   docker network create --driver bridge --subnet 172.30.0.0/24 --opt com.docker.network.bridge.name=fournil-runs --opt com.docker.network.bridge.enable_icc=false fournil-runs
   ```

3. Filter it, as root, giving the model gateway's address and port, and the broker's when a
   project turns the broker on.

   ```sh
   sudo sh runner-docker/firewall.sh fournil-runs --gateway 172.30.0.1:7080 --broker 172.30.0.1:7070
   ```

   :::note
   The rules do not survive a reboot: apply them again once the engine has started, from a
   systemd unit for instance.
   :::

   A rootless engine keeps its bridges in a network namespace of its own: run the script there,
   through `nsenter` into the namespace of the engine's RootlessKit process, and add a
   `--deny <address>` for each public address of the host, which the runs otherwise reach
   through the engine's user-mode network. Podman's resolver answers the runs on the host:
   add `--dns`, and give netavark the `nftables` firewall driver, whose rules leave the
   script's in force.

4. Set [`[runner.docker]`](/reference/configuration/#runnerdocker) in the configuration:

   ```toml
   [runner.docker]
   image = "fournil-run:1.10.0"
   socket = "/run/user/1000/docker.sock"
   gateway = { listen = "172.30.0.1:7080", url = "http://172.30.0.1:7080" }
   broker = { listen = "172.30.0.1:7070", url = "http://172.30.0.1:7070" }
   ```

   The runs reach their model through the [model gateway](/architecture/model-gateway/) inside
   `fournil run`, at that address.

The run's files take the disk of the engine's data root, unbounded: give it a filesystem of its
own, apart from Fournil's state directory and the database. On a cloud whose resolver sits at a
private or link-local address, set the engine's `dns` to a public resolver, since the runs reach
neither.

:::note[What Fournil checks]
`fournil run` refuses to start when the image or the network is missing, when the network has
IPv6 addresses, or when a container it starts there has an IPv6 address or reaches the host on
any of its addresses, the database, a cloud's metadata endpoint, or another container of the
network. It checks every run's container the same way before the run starts. At start, it
removes the run containers of its `instance` it finds on the host.
:::
