---
title: Command line
description: "Fournil's commands, their options and the environment variables that set them."
sidebar:
  order: 2
---

Fournil is one binary with several commands. Every option is also set by its environment variable;
the option on the command line wins over the variable.

| Command | What it does |
| --- | --- |
| `fournil migrate` | Brings the database to the schema of this build and gives each component its role, then exits. See [Deploy Fournil](/operate/deploy/#migrating-the-database). |
| `fournil standalone` | Runs every component in one process, the web UI included: it reconciles the forges with the tickets on every tick, until stopped. See [Deploy Fournil](/operate/deploy/). |
| `fournil controller` | Runs the puller, the scheduler and the publisher in one process, until stopped, one replica or several. It runs no agent. See [the roles apart](/architecture/what-runs-where/#the-roles-apart). |
| `fournil puller` | Reads the forges and keeps what they say in the database, until stopped: one or several, which share the workspaces. See [the puller](/architecture/components/#puller). |
| `fournil scheduler` | Decides each ticket's next step, until stopped: one instance at a time, the others wait for their turn. It runs no agent. See [the scheduler](/architecture/components/#scheduler). |
| `fournil publisher` | Does what the scheduler asks of the forges, from the queue it fills, until stopped: one or several, beside the publisher `fournil standalone` or `fournil controller` runs. See [the publisher's queue](/architecture/components/#the-publishers-queue). |
| `fournil ui` | Serves the web UI and its API alone, from the database the other components keep, one replica or several. See [Serve the web UI](/operate/web-ui/). |
| `fournil gateway` | Serves the [model gateway](/architecture/model-gateway/) the run pods and containers reach their model through, one replica or several on the same database. See [where it runs](/architecture/model-gateway/#where-it-runs). |
| `fournil broker` | Serves the [broker](/architecture/broker/) the run pods and containers share facts through, one replica or several on the same database. |
| `fournil messages` | Prints what agents shared through the broker, and who read it, from the event log. See [Read what the agents told each other](/use/agent-messages/). |
| `fournil events` | Exports the event log as JSONL. See [State and events](/architecture/state-and-events/#the-event-log). |
| `fournil mcp` | Gives a person's own agent the tools to open tickets, over MCP. See [Write tickets from your agent](/use/tickets-from-your-agent/). |
| `fournil key-pair` | Writes a new key pair, for the workspaces' credentials, the model gateway or the runners. See [Deploy Fournil](/operate/deploy/#configuration). |

## Every command

| Variable | Option | Default | Description |
| --- | --- | --- | --- |
| `FOURNIL_CONFIG_FILE` | `--config-file` | `fournil.toml` | The [configuration](/reference/configuration/) file. `fournil gateway` uses its `[database]` alone, and `fournil key-pair` and `fournil mcp` read none. |
| `FOURNIL_LOG_FILTER` | `--log-filter` | `info` | A [`tracing` filter directive](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html#directives), such as `info,scheduler=debug`. |
| `FOURNIL_LOG_FORMAT` | `--log-format` | `text` | `text` or `json`, written to standard error. |

## `fournil migrate`

It takes no option of its own. It connects as the owner `database.url` names, on PostgreSQL 16 or
later, applies the migrations the database lacks, creates each component's role when it is
missing, sets the password of each role it created whose `password_file` the configuration
names, and grants every role its tables. It exits non-zero when any of it fails. Two `fournil migrate` started together wait for
each other.

## `fournil standalone`

It connects as the scheduler's role and as the UI's, and refuses to start until `fournil migrate`
has brought the database to the schema of its build. It takes the options of
[`fournil ui`](#fournil-ui), which configure the web UI it serves, and the
same variables. `SIGTERM` or `SIGINT` stops the web UI and the loops together, once the pass and the
tick under way and the publisher's commands have ended: it stops the agents still running, and the next `fournil standalone` resumes their
sessions. When the web UI cannot listen, or stops on its own, it stops too, as it does when another
publisher uses its `state_dir`.

While another instance holds the [instance lock](/architecture/components/#the-instance-lock), it
serves the web UI and waits for its turn to do the rest.

## `fournil controller`

It takes no option of its own. It runs [`fournil puller`](#fournil-puller), [`fournil
scheduler`](#fournil-scheduler) and [`fournil publisher`](#fournil-publisher) in one process, and
connects as the scheduler's role alone. Each replica has a `state_dir` of its own. One role that fails
stops the two others. `SIGTERM` or `SIGINT` stops it once the pass and the tick under way and the
publisher's commands have ended, ten minutes at most.

:::caution[It runs no agent]
It asks [`fournil runner`](#fournil-runner) for its runs, once
[`runner.public_key_file`](/reference/configuration/#runner) names the runners' key. Without it, a ticket
whose next step is a run waits in the state it is in.
:::

## `fournil puller`

It takes no option of its own. It connects as the puller's role, and refuses to start until
`fournil migrate` has brought the database to the schema of its build. It opens the
workspaces' forge credentials with the private key of
[`[model_providers]`](/reference/configuration/#model_providers), the same for every puller. `SIGTERM` or `SIGINT` stops it once the
pass under way has ended, and leaves its workspaces to the others at once.

## `fournil scheduler`

It takes no option of its own. It connects as the scheduler's role, and refuses to start until
`fournil migrate` has brought the database to the schema of its build. It reads
the private key of `[model_providers]`, and starts
pi to list the prices of its models. It purges what deleted workspaces left and sends the
notifications too. `SIGTERM` or `SIGINT` stops it once the tick under way has ended, or at once while
it waits for the instance lock. Like `fournil controller`, it asks `fournil runner` for its runs.

## `fournil runner`

It takes no option of its own. It starts the runs a `fournil scheduler` or a `fournil controller` asks
for, in the pods of `[runner.kubernetes]` or the containers of `[runner.docker]`, and refuses to start
without one of the two. It connects as the runner's role, and refuses to start until
`fournil migrate` has brought the database to the schema of its build. It opens the runs with
[`runner.private_key_file`](/reference/configuration/#runner), the same for every runner, and keeps its
mirrors in a `state_dir` no other runner uses: it waits while another uses it. `SIGTERM` or `SIGINT`
interrupts its runs, whose sessions are resumed on another runner, or on the next one started.

Its runs reach their model through a [`fournil gateway`](#fournil-gateway) and the other agents through a
[`fournil broker`](#fournil-broker): the scheduler refuses to start with `runner.public_key_file` while the
runner's `broker` has a `listen`.

## `fournil publisher`

It takes no option of its own. It connects as the publisher's role, and refuses to start until
`fournil migrate` has brought the database to the schema of its build. It opens the workspaces' forge
credentials with the private key of [`[model_providers]`](/reference/configuration/#model_providers),
and keeps its clones in a `state_dir` that no other publisher uses, those of `fournil standalone` and
`fournil controller` included: it refuses to start on a shared one. `SIGTERM` or `SIGINT`
stops it once its commands under way have ended, ten minutes at most.

## `fournil ui`

It connects as the UI's role, and refuses to start until `fournil migrate` has brought the
database to the schema of its build.

| Variable | Option | Default | Description |
| --- | --- | --- | --- |
| `FOURNIL_UI_LISTEN` | `--listen` | `127.0.0.1:8080` | The address it listens on. |
| `FOURNIL_UI_PUBLIC_URL` | `--public-url` | `http://` and the listen address, on a loopback address only | The URL people reach it at, which login providers send them back to and the links it creates point at. Required on any other address. |
| `FOURNIL_UI_SESSION_KEY_FILE` | `--session-key-file` | a key drawn at start-up | The key that signs session cookies, at least 32 random bytes. Without it, a restart logs everyone out. [Several replicas](/operate/web-ui/#run-several-replicas) need the same one. |
| `FOURNIL_UI_ALLOWED_ORIGINS` | `--allowed-origin` | none | Origins, such as `https://dash.example.com`, whose pages may read the API with the person's session. The option repeats; the variable separates them with commas. |
| `FOURNIL_UI_CLIENT_IP_HEADER` | `--client-ip-header` | the connection's address | The header the reverse proxy in front writes the client's address in, such as `X-Forwarded-For`, its last entry read. The failed-login limits count per address. |

## `fournil gateway`

It connects as the gateway's role, and refuses to start until `fournil migrate` has brought the
database to the schema of its build.

| Variable | Option | Default | Description |
| --- | --- | --- | --- |
| `FOURNIL_GATEWAY_LISTEN` | `--listen` | `0.0.0.0:7080` | The address the run pods reach the gateway at. |
| `FOURNIL_GATEWAY_PRIVATE_KEY_FILE` | `--private-key-file` | required | The gateway's private key, an X25519 key in PEM (PKCS#8) as [`fournil key-pair`](#fournil-key-pair) writes it, the same for every replica. It opens the credentials of the runs in flight, which the scheduler seals to the public key that `runner.kubernetes.gateway.public_key_file` or `runner.docker.gateway.public_key_file` names. |

`SIGTERM` or `SIGINT` stops it, once its calls under way end or a minute has passed. The runs go on
through the other replicas, or through the next one started.

## `fournil broker`

It connects as the broker's role, and refuses to start until `fournil migrate` has brought the
database to the schema of its build. It serves the runs at the `url` of the runner's
[`broker`](/reference/configuration/#runnerkubernetes), and refuses to start when the configuration has neither
`[runner.kubernetes]` nor `[runner.docker]`. Leave `listen` out of that section, so that `fournil standalone` serves none
beside it. It reads no private key. `SIGTERM` or `SIGINT` stops it once the calls under way have ended, ten
seconds at most.

| Variable | Option | Default | Description |
| --- | --- | --- | --- |
| `FOURNIL_BROKER_LISTEN` | `--listen` | `0.0.0.0:7070` | The address the runs reach the broker at. On a Docker host, give it the runs' network's gateway, such as `172.30.0.1:7070`: the default listens on every interface. |

## `fournil messages`

It connects as the UI's role, and refuses to start until `fournil migrate` has brought the
database to the schema of its build.

| Variable | Option | Default | Description |
| --- | --- | --- | --- |
| `FOURNIL_MESSAGES_PROJECT` | `--project` | all | Only the messages of this project, by its id. |
| `FOURNIL_MESSAGES_FORGE` | `--forge` | all | Only the messages posted from this forge. |
| `FOURNIL_MESSAGES_REPOSITORY` | `--repository` | all | Only the messages posted from this repository, its path on its forge. |
| `FOURNIL_MESSAGES_ISSUE` | `--issue` | all | Only the messages posted from this issue. |
| `FOURNIL_MESSAGES_RUN` | `--run` | all | Only the messages posted by this run. |
| `FOURNIL_MESSAGES_FORMAT` | `--format` | `text` | `text`: one block per message, its text escaped, then who read it. `json`: the matching `message.posted` events and the `message.read` events that delivered them, as CloudEvents, one per line. |

## `fournil events`

```sh
fournil events > events.jsonl
```

It takes no option of its own. It connects as the UI's role, like `fournil messages`, and writes
every event of the log to standard output in the order they were appended, one CloudEvents document
per line, then exits.

## `fournil mcp`

It runs on a person's machine, started by their agent, and speaks MCP on standard input and output. It
reads no configuration and connects to no database: it calls the API of the web UI at `--url`, and
follows no redirect.

| Variable | Option | Default | Description |
| --- | --- | --- | --- |
| `FOURNIL_MCP_URL` | `--url` | required | The URL people reach the web UI at. `https://`, or `http://` on the loopback. |
| `FOURNIL_MCP_TOKEN_FILE` | `--token-file` | required | The file that holds the [API token](/use/api/), one created with *May create tickets*. |

## `fournil key-pair`

| Variable | Option | Default | Description |
| --- | --- | --- | --- |
| `FOURNIL_KEY_PAIR_PRIVATE_KEY_FILE` | `--private-key-file` | required | Where to write the private key, an X25519 key in PEM (PKCS#8), readable by its owner only: [`model_providers.private_key_file`](/reference/configuration/#model_providers). |
| `FOURNIL_KEY_PAIR_PUBLIC_KEY_FILE` | `--public-key-file` | required | Where to write its public key, in PEM: [`model_providers.public_key_file`](/reference/configuration/#model_providers). |

It refuses a file that exists, and writes no private key without its public key. It reads no
configuration.
