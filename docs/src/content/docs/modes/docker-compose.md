---
title: Docker Compose
description: "Each component of Fournil, its database and its runs in containers of their own, on one host."
sidebar:
  order: 2
---

In this mode, Docker Compose runs each [component](/architecture/what-runs-where/#docker-compose) of
Fournil in a container of its own on one host, with their PostgreSQL, and `fournil runner` starts
each run in a container of its own there. A run container mounts nothing of the
host, runs unprivileged on a read-only root filesystem within memory, CPU and process limits, on a
network the host's firewall filters: it reaches DNS, the model gateway, the broker and the
internet, but neither the host, nor the database, nor another run. An instance that several
teams share and that has no Kubernetes cluster uses this mode
([Run sandbox](/security/sandbox/#docker-runner)).

The host is Linux with `iptables`, Docker Engine 28 or later and its Compose plugin. Everything else
comes from [deploy/docker-compose/](https://github.com/therealm-tech/fournil/tree/main/deploy/docker-compose),
in a clone of the repository.

:::caution[The runner holds the engine's socket]
`fournil runner` starts the runs through the engine's socket, and whoever holds a rootful Docker's
socket is root on the host, the secrets of every other service included. No other service of Fournil
mounts it, and nothing calls the runner: a flaw in the web UI, or a run that escapes its container,
gets an unprivileged account without the socket; a flaw in the runner itself gets root. A sandboxing
runtime, such as gVisor's `runsc` in [`runner.docker.runtime`](/reference/configuration/#runnerdocker),
puts one more wall around each run.
:::

## Set it up

1. Write the configuration from the example, then set the super admin's email, and
   [`allowed_hosts`](/reference/configuration/#allowed_hosts) for a GitLab instance or a model endpoint
   workspaces may connect to ([Configuration](/reference/configuration/)):

   ```sh
   cd deploy/docker-compose
   ```

   ```sh
   cp fournil.example.toml fournil.toml
   ```

2. Put the secrets the configuration names in `secrets/`, readable by the account the images run
   as, 65532: the session key, three key pairs, for the workspaces' credentials, the model gateway and
   the runner, and passwords, all drawn at random:

   ```sh
   mkdir secrets
   ```

   ```sh
   openssl rand -out secrets/ui-session.key 32
   ```

   ```sh
   for pair in model-credentials gateway runner; do openssl genpkey -algorithm X25519 -out "secrets/$pair.pem" && openssl pkey -in "secrets/$pair.pem" -pubout -out "secrets/$pair.pub"; done
   ```

   ```sh
   for password in postgres-password postgres-scheduler-password postgres-runner-password postgres-broker-password postgres-gateway-password postgres-ui-password super-admin-password; do openssl rand -base64 -out "secrets/$password" 24; done
   ```

   ```sh
   sudo chown -R 65532:65532 secrets && sudo chmod 0600 secrets/*
   ```

   Each service mounts only the files of `secrets/` it reads, which `docker-compose.yaml` lists
   under `secrets`: the owner's password reaches `fournil migrate` and PostgreSQL alone, and each
   private key the one service that opens something with it. A secret the configuration adds goes there
   too, and in the service that reads it, such as a login provider's client secret in `ui`.

3. Write the group that owns the engine's socket in `.env`, which Compose reads and git ignores:

   ```sh
   echo "DOCKER_GID=$(stat -c %g /var/run/docker.sock)" > .env
   ```

4. Start it:

   ```sh
   docker compose up --detach --build
   ```

The web UI listens on `http://127.0.0.1:8080`: put a reverse proxy in front, with its public URL in
`FOURNIL_PUBLIC_URL` and the header it writes the client's address in in
`FOURNIL_UI_CLIENT_IP_HEADER`, both in the environment Compose starts with
([Serve the web UI](/operate/web-ui/)). Then
sign in as the super admin, with the password in `secrets/super-admin-password`, and create a
[workspace](/use/workspaces/).

Before the components start, Compose runs `fournil migrate` once, as the database's owner:
it brings the schema to the one of the image, and gives each component its role, with the
passwords in `secrets/` ([Database roles](/architecture/components/#database-roles)).

Compose builds three images from the repository: Fournil's, the one every run starts from, and the
firewall's, which filters the runs' network before the runner starts, and again whenever the host
restarts. The runs reach their model through [`fournil gateway`](/architecture/model-gateway/) and
share facts through [`fournil broker`](/architecture/broker/), both at the runs' network gateway,
`172.30.0.1`. One process alone can listen there on a port, so Compose runs one replica of each
component.

:::note[What the runner checks]
`fournil runner` refuses to start when the image or the network is missing, when the network has
IPv6 addresses, or when a container it starts there has an IPv6 address or reaches the host on
any of its addresses, a cloud's metadata endpoint, or another container of the
network. It checks every run's container the same way before the run starts. It removes the run
containers of its `instance` that no runner follows.
:::

The run's files take the disk of the engine's data root, unbounded: give it a filesystem of its
own. On a cloud whose resolver sits at a private or link-local address, set the engine's `dns` to
a public resolver, since the runs reach neither.

## Upgrade

A component goes on with the schema it started on, so stop them all before the new image migrates:

```sh
docker compose down --remove-orphans
```

```sh
docker compose up --detach --build
```

`docker compose down` keeps the database and the state, which are in volumes. It waits up to eleven
minutes for the publisher's commands under way. The runs it interrupts resume their sessions once
the components are back.
