---
title: Docker Compose
description: "Fournil, its database and its runs on one host, each run in a container of its own."
sidebar:
  order: 2
---

In this mode, Docker Compose runs `fournil standalone`, which serves the web UI, and its PostgreSQL on one host, and
Fournil starts each run in a container of its own there. A run container mounts nothing of the
host, runs unprivileged on a read-only root filesystem within memory, CPU and process limits, on a
network the host's firewall filters: it reaches DNS, the model gateway, the broker and the
internet, but neither the host, nor the database, nor another run. An instance that several
teams share and that has no Kubernetes cluster uses this mode
([Run sandbox](/security/sandbox/#docker-runner)).

The host is Linux with `iptables`, Docker Engine and its Compose plugin. Everything else comes
from [deploy/docker-compose/](https://github.com/therealm-tech/fournil/tree/main/deploy/docker-compose),
in a clone of the repository.

:::caution[Fournil holds the engine's socket]
Fournil starts the runs through the engine's socket, and whoever holds a rootful Docker's socket
is root on the host. The web UI runs in that same process. A run that escapes its container gets the host as an unprivileged account,
without the socket; a flaw in Fournil itself gets root. A sandboxing runtime, such as gVisor's
`runsc` in [`runner.docker.runtime`](/reference/configuration/#runnerdocker), puts one more wall
around each run.
:::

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
   as, 65532: keys and passwords drawn at random:

   ```sh
   mkdir secrets
   ```

   ```sh
   openssl rand -out secrets/ui-session.key 32
   ```

   ```sh
   openssl genpkey -algorithm X25519 -out secrets/model-credentials.pem
   ```

   ```sh
   openssl pkey -in secrets/model-credentials.pem -pubout -out secrets/model-credentials.pub
   ```

   ```sh
   for password in postgres-password postgres-scheduler-password postgres-ui-password postgres-gateway-password super-admin-password; do openssl rand -base64 -out "secrets/$password" 24; done
   ```

   ```sh
   sudo chown -R 65532:65532 secrets && sudo chmod 0600 secrets/*
   ```

   Each service mounts only the files of `secrets/` it reads, which `docker-compose.yaml` lists
   under `secrets`: the owner's password reaches `fournil migrate` and PostgreSQL alone. A
   secret the configuration adds, such as a login provider's client secret, goes there too, and in the services that read it.

3. Start it, with the group that owns the engine's socket:

   ```sh
   DOCKER_GID=$(stat -c %g /var/run/docker.sock) docker compose up --detach --build
   ```

The web UI listens on `http://127.0.0.1:8080`: put a reverse proxy in front, and give its public
URL in `FOURNIL_PUBLIC_URL` when starting Compose ([Serve the web UI](/operate/web-ui/)). Then
sign in as the super admin, with the password in `secrets/super-admin-password`, and create a
[workspace](/use/workspaces/).

Before `fournil standalone` starts, Compose runs `fournil migrate` once, as the database's owner:
it brings the schema to the one of the image, and gives `fournil standalone` the scheduler's role,
the UI's and the model gateway's, with the passwords in `secrets/`
([Database roles](/architecture/components/#database-roles)). Each `docker compose up` of a new
image migrates the same way.

Compose builds three images from the repository: Fournil's, the one every run starts from, and the
firewall's, which filters the runs' network before Fournil starts, and again whenever the host
restarts. The runs reach their model through the [model gateway](/architecture/model-gateway/)
inside `fournil standalone`, at the runs' network gateway, `172.30.0.1`.

:::note[What Fournil checks]
`fournil standalone` refuses to start when the image or the network is missing, when the network has
IPv6 addresses, or when a container it starts there has an IPv6 address or reaches the host on
any of its addresses, the database, a cloud's metadata endpoint, or another container of the
network. It checks every run's container the same way before the run starts. At start, it
removes the run containers of its `instance` it finds on the host.
:::

The run's files take the disk of the engine's data root, unbounded: give it a filesystem of its
own. On a cloud whose resolver sits at a private or link-local address, set the engine's `dns` to
a public resolver, since the runs reach neither.
