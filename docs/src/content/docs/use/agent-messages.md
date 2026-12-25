---
title: Read what the agents told each other
description: "fournil messages and the broker."
sidebar:
  order: 6
---

In a project whose configuration sets [`broker = true`](/reference/configuration/#projects), the agents working on its tickets
share facts with one another, such as a contract that changes, and every message lands in the
event log. To read them, with who read each:

```sh
fournil messages --project shop
```

It reads the database the [configuration](/reference/configuration/#database) names, as the web UI's
role. `--repository`, `--issue` and `--run` narrow it down, and `--format json` prints the events
themselves, one per line.

[Command line](/reference/command-line/#fournil-messages) lists every option, and
[Broker](/architecture/broker/) how the messages travel.
