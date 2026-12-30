---
title: Docker Compose
description: "Each component of Fournil, its database and its runs in containers of their own, on one host."
sidebar:
  order: 2
---

In this mode, Docker Compose runs each [component](/architecture/what-runs-where/#docker-compose) of
Fournil in a container of its own on one host, with their PostgreSQL, and `fournil runner` starts
each run there in a container of its own, and the commands of an author in
[a second one](/security/sandbox/#two-containers-for-an-author). A run container mounts nothing of the
host, runs unprivileged on a read-only root filesystem within memory, CPU and process limits, on a
network the host's firewall filters: it reaches DNS, the model gateway, the broker and the
internet, but neither the host, nor the database, nor another run. An instance that several
teams share and that has no Kubernetes cluster uses this mode
([Run sandbox](/security/sandbox/#docker-runner)).

The host is Linux with `iptables`, Docker Engine 28 or later and its Compose plugin. Everything else
comes from [deploy/docker-compose/](https://github.com/therealm-tech/fournil/tree/main/deploy/docker-compose),
in a clone of the repository.

:::caution[The runner holds the engine's socket]
`fournil runner` starts the runs through the engine's socket. Whoever holds it reads the secrets of
every container of the engine, and is root on the host when the engine is rootful. No other service of
Fournil mounts it, and nothing calls the runner.

A run that escapes its container gets no socket, but the account Fournil's services run as, which owns
the files of `secrets/`. A directory root alone enters, below, keeps it from reading them there, but not
from [the services' processes](/security/limitations/). A sandboxing runtime, such as
gVisor's `runsc` in [`runner.docker.runtime`](/reference/configuration/#runnerdocker), puts one more
wall around each run.
:::

## On your machine, to try it

The `stack` profile of the repository's
[docker-compose.yaml](https://github.com/therealm-tech/fournil/blob/main/docker-compose.yaml) runs
the same components, firewall and run containers on any machine Docker runs on, Docker Desktop and
OrbStack on macOS included, whose Linux VM the firewall filters. What makes it start in one command
also makes it fit for trying Fournil alone:

- its PostgreSQL has no password, and no network: the components reach it through a socket they
  share, and any of them as its owner;
- every component reads [deploy/local/fournil.toml](https://github.com/therealm-tech/fournil/blob/main/deploy/local/fournil.toml),
  and the key pairs a service draws on the first start;
- the runner holds the engine's socket, as here, and a rootful engine's socket is root on the
  machine, or under Docker Desktop and OrbStack on their Linux VM and the folders of the Mac it
  shares;
- its runs' firewall uses the same chains as this mode's: an engine that runs an instance of this
  mode cannot run the profile beside it.

From a clone of the repository:

```sh
docker compose --profile stack up --build --detach
```

On Linux, the profile needs Docker Engine 28 or later, which keeps the UI's port from the local
network, and `DOCKER_GID` names the group of the engine's socket; Docker Desktop's and OrbStack's
belong to root, the default. The web UI listens on `http://localhost:8080`: sign in as
`admin@example.com`, the email the configuration names, with the password `fournil-local`.

Every program of the machine and every container of its engine reach the UI, and sign in with that
password too: set another before giving Fournil a forge token or a model key.
`FOURNIL_SUPER_ADMIN_PASSWORD`, 12 characters or more, written in `.env` at the root of the clone,
which git ignores, replaces it once the UI's container is recreated, and signs out every session of
the super admin. Exported instead, it has to be at every `up` that recreates the UI, or
`fournil-local` comes back. `docker compose config` prints it.

```sh
docker compose --profile stack up --detach --force-recreate --no-deps ui
```

`docker compose --profile stack down` stops it, and `--volumes` deletes everything, the tests'
database too.

## Set it up

1. Write the configuration from the example, then set the super admin's email, and
   [`allowed_hosts`](/reference/configuration/#allowed_hosts) for a GitLab instance or a model endpoint
   workspaces may connect to, or a registry their tools images may come from ([Configuration](/reference/configuration/)):

   ```sh
   cd deploy/docker-compose
   ```

   ```sh
   cp fournil.example.toml fournil.toml
   ```

2. Put the secrets the configuration names in `secrets/`: the session key, three key pairs, for the
   workspaces' credentials, the model gateway and the runner, and passwords, all drawn at random. The
   files belong to the account the images run as, 65532, in a directory root alone enters:

   ```sh
   mkdir -m 0700 secrets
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
   sudo sh -c 'chown 65532:65532 secrets/* && chmod 0600 secrets/* && chown root secrets && chmod 0700 secrets'
   ```

   Each service mounts only the files of `secrets/` it reads, which `docker-compose.yaml` lists
   under `secrets`: the owner's password reaches `fournil migrate` and PostgreSQL alone, and each
   private key the one service that opens something with it. A secret the configuration adds goes there
   too, and in the service that reads it, such as a login provider's client secret in `ui`.

3. Write in `.env`, which Compose reads and git ignores, the group that owns the engine's socket, the
   URL people reach the web UI at, and the header your reverse proxy writes the client's address in:

   ```sh
   echo "DOCKER_GID=$(stat -c %g /var/run/docker.sock)" > .env
   ```

   ```sh
   echo "FOURNIL_PUBLIC_URL=https://fournil.example.com" >> .env
   ```

   ```sh
   echo "FOURNIL_UI_CLIENT_IP_HEADER=X-Forwarded-For" >> .env
   ```

   To try Fournil with no reverse proxy, leave the last two out.

4. Start it:

   ```sh
   docker compose up --detach --build
   ```

The web UI listens on `http://127.0.0.1:8080`, where the reverse proxy sends its requests
([Serve the web UI](/operate/web-ui/)). Then
sign in as the super admin, with the password
`sudo cat secrets/super-admin-password` prints, and create a [workspace](/use/workspaces/).

Before the components start, Compose runs `fournil migrate` once, as the database's owner:
it brings the schema to the one of the image, and gives each component its role, with the
passwords in `secrets/` ([Database roles](/architecture/components/#database-roles)).

Compose builds four images from the repository: Fournil's, the one pi runs in, the
[tools image](/security/sandbox/#the-tools-image) the authors' commands run in, and the firewall's, which filters the runs' network before the runner starts, and again whenever the host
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
