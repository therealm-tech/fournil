---
title: Serve the web UI
description: "Run fournil ui behind its public URL."
sidebar:
  order: 3
---

`fournil ui` serves a web UI that shows, per workspace, the board of a milestone and its live flow from the
queue to the merge, what waits on a person, the runs with their transcripts and costs, the
messages agents shared, the history, and the releases.
Its API is public: the reference is at `/docs` on the UI's own address, and
[Call the API from a script](/guides/api/) says how to reach it with a token. It reads the same configuration file as
`fournil run`, on the same machine, since it follows its event log and artifact store. It
reads the forges with the same credentials, once every [`timing.poll_interval`](/reference/configuration/#timing), which adds to
what `fournil run` spends of their API quota.

A login lasts eight hours. Draw a session key so that a restart keeps people logged in:

```sh
openssl rand -out /run/secrets/fournil-session.key 32
```

```sh
fournil ui --listen 0.0.0.0:8080 --public-url https://fournil.example.com
```

[Command line](/reference/command-line/#fournil-ui) lists its options. Behind a reverse proxy,
set `--public-url` to the address people use and `--client-ip-header` to the header the proxy
writes the client's address in.

Replacing the session key logs everyone out. Five wrong passwords for one account from one
address, fifty for one account, or twenty from one address refuse more tries for 15 minutes:
behind a reverse proxy, set `--client-ip-header`, or every person counts as the proxy's address.

Who signs in, and how, is next: [Accounts and sign-in](/guides/accounts/).
