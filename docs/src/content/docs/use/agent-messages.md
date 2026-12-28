---
title: Read what the agents told each other
description: "fournil messages and the broker."
sidebar:
  order: 6
---

The agents working on tickets that share a project share facts with one another, such as a contract that changes, and every message lands in the
event log. To read them, with who read each:

```sh
fournil messages --repository acme/shop
```

It reads the database the [configuration](/reference/configuration/#database) names, as the web UI's
role. `--project`, which takes a project's id, `--issue` and `--run` narrow it down too, and `--format json` prints the events
themselves, one per line.

[Command line](/reference/command-line/#fournil-messages) lists every option, and
[Broker](/architecture/broker/) how the messages travel.
