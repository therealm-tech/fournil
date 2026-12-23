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
options as `fournil ui`; alone, `fournil ui` reads the same configuration file, on the same machine
as the `fournil standalone` that writes the event log and artifact store it follows. It never reads
the credentials `[forges]` names, whose files its account needs no access to: what the forges say of
the tickets comes from the database, where `fournil standalone` keeps it every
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

Who signs in, and how, is next: [Accounts and sign-in](/operate/accounts/).
