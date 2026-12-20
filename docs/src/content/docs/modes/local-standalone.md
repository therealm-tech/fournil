---
title: Local standalone
description: "Fournil and its agents on one host, each run a process under Fournil's account."
sidebar:
  order: 1
---

In this mode, the default, `fournil run` starts each run as a process of its own host, under the
account Fournil runs as, whenever the configuration sets neither `[runner.docker]` nor `[runner.kubernetes]`. The model gateway and the broker run
inside `fournil run`. It is the shortest way to a working instance, for one team on repositories
it trusts.

:::caution[The sandbox is no boundary here]
An agent reads what Fournil's account reads: the configuration, the key file that seals the
workspaces' model credentials, the database credentials, every other run's environment. An
instance that several teams share, or that works repositories it does not trust, uses
[local distributed](/modes/local-distributed/) or [Kubernetes](/modes/kubernetes/).
:::

1. Install pi on the host, as [Deploy Fournil](/operate/deploy/#prerequisites) says, and mise,
   which installs each repository's tools before an author or a releaser runs.

2. When pi comes through a launcher that reads its configuration from `HOME`, such as mise's
   shim, give the real binary, the path this prints, as `runner.local.pi.program`:

   ```sh
   mise which pi
   ```

3. Start Fournil:

   ```sh
   fournil run
   ```

:::note[What Fournil checks]
`fournil run` starts pi with an empty home before it starts, and refuses to start when pi is not
found or fails there.
:::

Each run gets a home of its own, an emptied environment and a copy of the repositories it reads;
`runner.local.home` sets what that home starts with. [Run sandbox](/security/sandbox/#local-runner)
details what a run gets, and the [configuration reference](/reference/configuration/#runnerlocal)
every key of `[runner.local]`.
