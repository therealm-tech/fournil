---
title: Read what the agents told each other
description: "fournil messages and the broker."
sidebar:
  order: 11
---

In a project whose configuration sets [`broker = true`](/reference/configuration/#projects), the agents working on its tickets
share facts with one another, such as a contract that changes, and every message lands in the
event log. To read them, with who read each:

```sh
fournil messages --state-dir /var/lib/fournil --project shop
```

`--repository`, `--issue`, `--run` and `--milestone` narrow it down, and `--format json` prints
the events themselves, one per line.

[Command line](/reference/command-line/#fournil-messages) lists every option, and
[Broker](/architecture/broker/) how the messages travel.
