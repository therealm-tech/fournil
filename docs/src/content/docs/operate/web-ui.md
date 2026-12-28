---
title: Serve the web UI
description: "Serve the web UI behind its public URL."
sidebar:
  order: 2
---

The web UI, which `fournil standalone` serves and `fournil ui` serves alone, shows, per workspace,
the board of a project's open tickets and their live flow from the queue to the merge, what waits on
a person, the runs with their transcripts and costs, the messages agents shared, and the history.
Its API is public: the reference is at `/docs` on the UI's own address, and [Call the API from a
script](/use/api/) says how to reach it with a token. `fournil standalone` serves it with the same
options as `fournil ui`; alone, `fournil ui` reads the same configuration file and the same
database, on any machine that reaches it. It cannot open the
credentials of the workspaces' forge connections: what the forges say of the tickets comes from the database, where `fournil standalone` keeps it every
[`timing.poll_interval`](/reference/configuration/#timing).

A login lasts eight hours. Draw a session key so that a restart keeps people logged in:

```sh
openssl rand -out /run/secrets/fournil-session.key 32
```

```sh
fournil standalone --listen 0.0.0.0:8080 --public-url https://fournil.example.com
```

[Command line](/reference/command-line/#fournil-standalone) lists its options. Behind a reverse proxy,
set `--public-url` to the address people use and `--client-ip-header` to the header the proxy
writes the client's address in.

Replacing the session key logs everyone out. Five wrong passwords for one account from one
address, fifty for one account, or twenty from one address refuse more tries for 15 minutes:
behind a reverse proxy, set `--client-ip-header`, or every person counts as the proxy's address.

## Run several replicas

Any number of `fournil ui` serve one database behind a load balancer, with no sticky session: a
login, a logout and the limits on failed logins hold on all of them. Give each the same
configuration and options:

1. the same `--session-key-file`: without it, each draws its own key, and a person signed in on one
   is a stranger to the others;
2. the same `--public-url`, the address of the load balancer;
3. `--client-ip-header`, the header the load balancer writes the client's address in;
4. the same `auth.super_admin`: a replica started with another password replaces it and drops the
   super admin's sessions, and one started with another email takes the role from the first.

They need no private key and no forge credential:
[what a replica holds](/architecture/web-ui/#several-replicas) says which files to mount.

Who signs in, and how, is next: [Accounts and sign-in](/operate/accounts/).
