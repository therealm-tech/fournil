---
title: Standalone
description: "Fournil, its web UI and its agents in one process on one host, each run a process under Fournil's account."
sidebar:
  order: 1
---

In this mode, the default, `fournil standalone` starts each run as a process of its own host, under the
account Fournil runs as, whenever the configuration sets neither `[runner.docker]` nor
`[runner.kubernetes]`. `fournil standalone` is every component of Fournil in one process: it serves the web UI, and runs the puller, the scheduler, the runner, the publisher, the model gateway and the broker. It is the shortest way to a working instance, for one team on repositories it trusts.

:::caution[The sandbox is no boundary here]
An agent reads what Fournil's account reads: the configuration, the private key that opens the
workspaces' model credentials, the database credentials, every other run's environment. An
instance that several teams share, or that works repositories it does not trust, uses
[Docker Compose](/modes/docker-compose/) or [Kubernetes](/modes/kubernetes/).
:::

1. Install Fournil and pi on the host, as [Deploy Fournil](/operate/deploy/#prerequisites) says, and
   [mise](https://mise.jdx.dev/getting-started.html): before an author runs, the local runner
   installs the repository's tools with it, from the repository's `mise.toml`, when it finds `mise` on
   the `PATH`.

2. When `pi` on the `PATH` is a launcher that reads its configuration from `HOME`, such as a
   version manager's shim, give the real binary's path as `runner.local.pi.program`.

3. Migrate the database, which also creates the role each component connects as
   ([Deploy Fournil](/operate/deploy/#migrating-the-database)):

   ```sh
   fournil migrate
   ```

4. Start Fournil:

   ```sh
   fournil standalone
   ```

   The web UI listens on `127.0.0.1:8080`; `--listen` and the other options of [`fournil standalone`](/reference/command-line/#fournil-standalone) move it, and [Serve the web UI](/operate/web-ui/) sets its public URL.

:::note[What Fournil checks]
`fournil standalone` starts pi with an empty home before it starts, and refuses to start when pi is not
found or fails there.
:::

Each run gets a home of its own, an emptied environment and a copy of the repositories it reads;
`runner.local.home` sets what that home starts with. [Run sandbox](/security/sandbox/#local-runner)
details what a run gets, and the [configuration reference](/reference/configuration/#runnerlocal)
every key of `[runner.local]`.

## In containers, to try it

[deploy/local/](https://github.com/therealm-tech/fournil/tree/main/deploy/local) runs
`fournil standalone` and its PostgreSQL with Docker Compose, on any machine Docker runs on, macOS
included. It draws the key pair itself. The super admin's password, 12 characters or more, comes from
`FOURNIL_SUPER_ADMIN_PASSWORD`, exported or written in `deploy/local/.env`, which git ignores; the
stack does not start without it. A run can read it, so draw one used nowhere else. From a clone of the
repository:

```sh
echo "FOURNIL_SUPER_ADMIN_PASSWORD=$(openssl rand -base64 18)" > deploy/local/.env
docker compose --file deploy/local/docker-compose.yaml up --build --detach
```

The web UI listens on `http://localhost:8080`. Sign in as `admin@example.com`, the email
`deploy/local/fournil.toml` names, with that password. Another value takes over once the container
is recreated, and signs out every session of the super admin:

```sh
docker compose --file deploy/local/docker-compose.yaml up --detach --force-recreate --no-deps fournil
```

The runs are processes of the `fournil` container, which holds git and pi but not mise: a
repository's tools are not installed. The sandbox is no boundary there either: a run reaches the
container's keys, the super admin's password and the database, as well as the internet, your network
and, with Docker Desktop or OrbStack, what your machine serves on `localhost`. Try it on repositories
and tickets you trust. It is no deployment: [Docker Compose](/modes/docker-compose/) is one.
`docker compose --file deploy/local/docker-compose.yaml down --volumes` deletes everything.
