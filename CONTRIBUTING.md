# Contributing

Bug reports and feature requests go to the
[issue tracker](https://github.com/therealm-tech/fournil/issues); a vulnerability is reported
privately, as [SECURITY.md](SECURITY.md) describes. Pull requests are welcome.

## Development setup

[mise](https://mise.jdx.dev) installs every tool at the version pinned in [mise.toml](mise.toml),
the Rust toolchain included. Install it from its
[getting-started page](https://mise.jdx.dev/getting-started.html). You also need Git, and
[Docker](https://docs.docker.com/get-started/get-docker/) with Compose for the tests' database.

From a fresh clone:

```sh
mise trust
```

```sh
mise install
```

```sh
task setup
```

`task setup` also deploys the agent skills [pollen.yaml](pollen.yaml) declares into `.claude/skills/`
and `.agents/skills/`, at the revision it pins, with [pollen](https://github.com/groupbees/pollen).
A skill the project needs is added to `pollen.yaml`, never to `.claude/skills/`, which pollen
rewrites. The project's own skills live in [.agents/project-skills/](.agents/project-skills/),
which `pollen.yaml` deploys beside the others: `fournil-docs` has an agent update the
documentation site in the change that makes it false. A personal skill of the same name in `~/.claude/skills/` takes precedence over the
project's in Claude Code. The [skills/](skills/) directory holds the skills fournil ships to the
repositories it manages, which `task setup` does not deploy.

The setup works when the hooks pass on the whole repository:

```sh
task lint
```

### The web UI

The single-page app is in [ui/web/](ui/web/), with its dependencies pinned in
[package-lock.json](ui/web/package-lock.json); `task setup` installs them. To work on it with hot
reload, against a fake API serving the sample data of [ui/web/src/fake/](ui/web/src/fake/), where
the signed-in account owns the workspace `acme` and views `labs`:

```sh
task web:dev
```

To work on it against a running `fournil standalone` or `fournil ui`, at `FOURNIL_UI_URL` or `http://127.0.0.1:8080`:

```sh
task web:dev:proxy
```

Its API types and response schemas, in [ui/web/src/api/generated/](ui/web/src/api/generated/), are
generated from the OpenAPI document of the `ui` crate and committed, so a change to the contract
shows in the diff and the front-end checks run without building the Rust code. After changing a
DTO, regenerate them:

```sh
task web:types
```

### The documentation site

The site at [therealm-tech.github.io/fournil](https://therealm-tech.github.io/fournil/) is an
[Astro Starlight](https://starlight.astro.build/) project in [docs/](docs/), with its dependencies
pinned in [package-lock.json](docs/package-lock.json); `task setup` installs them. It is the home
of what Fournil does and how it is built: a change to the code updates its page in the same pull
request. The pages are Markdown in [docs/src/content/docs/](docs/src/content/docs/), one directory
per sidebar group: `operate/` for the people who run an instance, `modes/` for each execution mode,
`use/` for the teams that use one, `workflow/` for how the work flows, `architecture/` for how
Fournil is built, `security/` for the sandbox, the threat model and what Fournil does not stop,
`reference/` for every configuration key and command-line option. A page orders itself in its group with `sidebar.order` in its frontmatter. The
home page is MDX, for its cards; every other page is plain Markdown. The guides under `operate/`,
`modes/` and `use/` show their top-level numbered list as steps, and the reference pages show each
table row as a key.

- Link another page by its root-absolute path, `/operate/deploy/`, never a relative one: the build
  adds the version's path in front. A file of the repository is linked by its `https://` URL on
  GitHub.
- A diagram is a `mermaid` block; the site's tests parse each one. It is drawn at its own size,
  no smaller than 70 % of it, so a wide one scrolls: draw a flowchart top to bottom, and keep it
  to about a dozen boxes.
- A warning, a note or a check Fournil makes is an aside, `:::caution`, `:::note` or `:::tip`.
- A key the configuration reads, or an environment variable a command reads, has a row in
  [reference/configuration.md](docs/src/content/docs/reference/configuration.md) or
  [reference/command-line.md](docs/src/content/docs/reference/command-line.md): the Rust tests of
  `domain` and `fournil` fail on a key or a variable one side has and the other lacks. A key's
  row is the first backticked cell of a table row, with `.` between tables, `[]` after an array
  of tables and `<name>` for an entry the operator names.

The site serves the latest release at `/`, the default branch at `/next/`, and each older minor
release at `/vX.Y/`, each version being the site of the default branch around the pages of its
tag. With no release, the default branch is served at `/`.

To work on it with hot reload, at `http://localhost:4321/fournil/`:

```sh
task docs:dev
```

To build every version as the deployment does, into `docs/dist/`, with the release tags fetched
first:

```sh
git fetch --tags
```

```sh
task docs:build
```

### The database

[docker-compose.yaml](docker-compose.yaml) runs the PostgreSQL the tests and a development
`fournil standalone` use, on port 5435 of the loopback, with no password. Its `stack` profile adds
every component of Fournil on a database of their own, each in a container of its own
([On your machine, to try it](https://therealm-tech.github.io/fournil/modes/docker-compose/#on-your-machine-to-try-it)). It runs without `fsync`,
which slows the tests down, so a crash of the machine can corrupt its data:
`docker compose down --volumes` starts it afresh. `task test` starts it; to start it alone:

```sh
task db
```

[.cargo/config.toml](.cargo/config.toml) points `DATABASE_URL` at it for what Cargo runs; a
`DATABASE_URL` in the environment wins. A migration is a new file under
[store-postgres/migrations](store-postgres/migrations), named `<version>_<description>.sql`. A
migration that has been merged never changes: `fournil migrate`, and every component, refuse a
database where an applied migration's checksum differs from the binary's. A development
`fournil standalone` or `fournil ui` starts once `fournil migrate` has run, which creates the
components' roles on that server with no password. A table a migration adds reaches no component
until [store-postgres/src/roles.rs](store-postgres/src/roles.rs) grants it, along with the table
of grants on the [Components](https://therealm-tech.github.io/fournil/architecture/components/#database-roles)
page, which a test keeps in step.
A query is a file under [store-postgres/queries](store-postgres/queries), which the code loads
with `include_str!` so that sqlfluff lints it too.

`task build` builds the UI into `ui/web/dist`, then the binary with it embedded, and fails if the
UI is missing. A plain `cargo build` without `ui/web/dist` still compiles: its UI is a page saying
it was not built.

## Running the tests

The code is a Cargo workspace: one crate per directory at the root, listed in
[Cargo.toml](Cargo.toml). The tests are unit tests beside the code; apart from those against a
real forge or a real model, below, they need nothing but the tools of [mise.toml](mise.toml),
`pi` among them, Git and the database above, which `task test` starts.

The tasks that run pi hand its binary to the tests in `FOURNIL_TEST_PI`, resolved with
`mise which pi` because mise's shim fails under the empty home a run gets; without the variable,
the tests take `pi` from the `PATH`.

The whole suite, which must be green before a pull request:

```sh
task test
```

Two runs of the Rust tests at once, from two worktrees for instance, need a PostgreSQL each:
`#[sqlx::test]` names a database after its test, so on a shared server one run drops the other's
databases, and both reach the server's limit of connections. `DATABASE_URL` points a run at
another server.

The Rust tests whose path matches a filter:

```sh
task test:rust -- lifecycle
```

[cargo-nextest](https://nexte.st) runs them, each in a process of its own: a test shares no static
with another, only the database server.

`task test` runs the web UI's tests too, with Vitest and Testing Library against the fake API. Those
whose name matches a filter:

```sh
task web:test -- -t "partial"
```

It also runs the documentation site's tests, with Node's test runner: its version planning, its
link and diagram plugins, and a parse of every diagram of its pages.

```sh
task docs:test
```

The coverage, with the HTML reports in `target/llvm-cov/html/` and `ui/web/coverage/`:

```sh
task coverage
```

The tests of the GitHub adapter against a real repository,
[therealm-tech/fournil-sandbox](https://github.com/therealm-tech/fournil-sandbox), are ignored by
default and run one at a time. They need the private key of a GitHub App installed on it, read from
`~/.config/fournil/github-app.pem` unless `FOURNIL_SANDBOX_GITHUB_PRIVATE_KEY_FILE` names another
file; `FOURNIL_SANDBOX_GITHUB_APP_ID` and `FOURNIL_SANDBOX_GITHUB_REPO` point them at another app or
repository. They create issues, labels, branches and pull requests, and remove them, failed or not;
their issues are closed as not planned, since deleting one takes the repository's admin. Two of them
wait for a CI run on the sandbox, about ten minutes in all:

```sh
task test:sandbox:github
```

The tests of the GitLab adapter against a real project,
[gleroy/fournil-sandbox](https://gitlab.com/gleroy/fournil-sandbox), are ignored by default and run
one at a time. They need a token with the `api` scope and the Owner role on it in `GITLAB_TOKEN`;
`FOURNIL_SANDBOX_GITLAB_URL` and `FOURNIL_SANDBOX_GITLAB_PROJECT` point them at another instance or
project. They create issues, labels, branches, merge requests and pipelines, and delete them, failed
or not. One of them waits for a CI run on the sandbox, about a minute:

```sh
task test:sandbox:gitlab
```

The engine's tests run the real `pi` against a fake model server, for free, in `task test`; the
one that calls a real model costs money, so `task test` leaves it out. It runs on its own, with a
model provider credential in `ANTHROPIC_API_KEY` or `ANTHROPIC_OAUTH_TOKEN`, on a small model and
a budget of a few cents:

```sh
task test:engine
```

The end-to-end tests run `fournil standalone` on both sandboxes with `pi` on a real model, so they
cost money too and `task test` leaves them out. Each one files a ticket, labels it `fournil::ready`
as a person, and follows it: on each forge, a ticket goes through the spec check, the author, CI and
the reviewer to a merged pull request; a test that passes for the author but fails in CI goes back
to the author; and a question the spec check asks is answered and the ticket resumes. Each test then
stops fournil with `SIGTERM` and removes the issues, pull requests and branches it created, failed
or not; the commits merged on a sandbox's default branch stay. They need, beside the settings of the
adapter tests above:

- a model provider credential in `ANTHROPIC_API_KEY` or `ANTHROPIC_OAUTH_TOKEN`, which each test
  seals, to a key pair of its own, in a workspace it creates in that database to hold the sandbox
  repository; fournil reads it from there, never from its environment;
- a person's GitHub token with write access to the GitHub sandbox in `FOURNIL_E2E_GITHUB_TOKEN`,
  `gh auth token` by default, since fournil ignores a `fournil::ready` that a bot applied;
- `git`, `mise` and `pi` on the `PATH`;
- the database of `DATABASE_URL`, which `task test:e2e` starts.

The agents run on `claude-haiku-5-5` unless `FOURNIL_E2E_MODEL` names another model, with a budget
of one dollar per ticket unless `FOURNIL_E2E_TICKET_BUDGET` sets another. A test waits for agents
and CI runs, from ten minutes to half an hour; one that fails keeps fournil's state directory,
`fournil.log` included, and prints where:

```sh
task test:e2e
```

The tests of one forge only:

```sh
task test:e2e -- gitlab
```

The Kubernetes runner's tests start real runs in a disposable [k3d](https://k3d.io) cluster,
`fournil-test`, whose k3s enforces NetworkPolicies: they check what a run pod can see and reach,
and that its commits come back. They need Docker, and download the k3s image, about 85 MB, on
the first run. `task test:kubernetes` creates the cluster when it is missing, builds the run and
tools images and imports them, applies [runner-kubernetes/manifests](runner-kubernetes/manifests/) and the
fixtures of [runner-kubernetes/tests/cluster](runner-kubernetes/tests/cluster/), then runs the
tests as the runner's service account, on the database `task db` starts. The cluster's kubeconfig is
`target/k3d-fournil-test.kubeconfig`, never merged into `~/.kube/config`, and the tests refuse any
other context:

```sh
task test:kubernetes
task cluster:down
```

The Docker runner's tests start real runs on a disposable Docker host, `fournil-test-docker`: a
Docker in a privileged container of yours, its API published on `127.0.0.1:23750` alone. They
check what a run container can see and reach, that `fournil standalone` refuses a network that lets it
reach the host, and that its commits come back. They download the Docker image, about 110 MB, on
the first run. `task test:docker` starts the host when it is missing, builds the run and tools
images and loads them there, then runs [runner-docker/tests/docker/setup.sh](runner-docker/tests/docker/setup.sh)
in it: the runs' network filtered by [runner-docker/firewall.sh](runner-docker/firewall.sh), as
[the Docker Compose guide](https://therealm-tech.github.io/fournil/modes/docker-compose/) sets it up, a
network left unfiltered, a database and services of the host to probe. The runs' artifacts go to
the database `task db` starts.
The tests refuse a Docker host without that unfiltered network:

```sh
task test:docker
task dind:down
```

`task test:compose` starts the deployment of [deploy/docker-compose](deploy/docker-compose/) on another
disposable Docker host, `fournil-test-compose`, set up as its guide says, and has a ticket go through
two runs there, the spec check and the author's, whose agent runs a command in the tools container. The forge and the model are fake, served by
[check.mjs](deploy/docker-compose/check/check.mjs), so it takes no account and costs nothing; pi and every
component of Fournil are real. It builds the four images first, which takes several minutes the first
time, and fails when a run does not finish or when a service stopped or restarted. Run it when a change
touches the deployment or how the components talk:

```sh
task test:compose
task compose:down
```

A new behaviour comes with its tests, a fix with the test that would have caught it. A test reads
as given, when, then, and its name states the behaviour. The ports of the `domain` crate have
generated mocks behind its `mock` feature: a crate testing against a port adds
`domain = { path = "../domain", features = ["mock"] }` to its `[dev-dependencies]` and uses
`MockTickets`, `MockRunner` and the like. A test against the database takes a `PgPool` from
`#[sqlx::test]`, which creates a database for it alone; outside `store-postgres`, it names the
migrations with `migrator = "store_postgres::MIGRATOR"`, and reaches the database as the component
it tests with `store_postgres::testing::as_component`, behind the `testing` feature, so that a query
outside the component's grants fails there as in production.

`task --list` shows the other tasks, `task build` among them.

## Pre-commit hooks

The hooks in [.pre-commit-config.yaml](.pre-commit-config.yaml) must pass before a commit is pushed.

```sh
task lint
```

```sh
pre-commit run cargo-clippy --all-files
```

| Hook | Checks | Fix |
| --- | --- | --- |
| `biome` | the web UI's formatting and lint rules | `npm --prefix ui/web run lint -- --write` |
| `tsc` | the web UI's types | the reported errors |
| `web-types` | that the web UI's generated types match the API | commit the files it regenerated |
| `docs-biome` | the documentation site's formatting and lint rules | `npm --prefix docs run lint -- --write` |
| `astro-check` | the documentation site's types and page frontmatter | the reported errors |
| `sqlfluff-lint` | the style of the migrations and queries, per [.sqlfluff](.sqlfluff) | `sqlfluff fix <file>` |
| `hadolint`, `trivy-dockerfile*` | the Dockerfiles: the run image's, the tools image's, Fournil's and the firewall's | the reported lines |

`--no-verify` and `SKIP=` are not the fix: a red hook is a real finding. If a rule is wrong for this
repository, change its configuration in the same pull request and say why.

## Continuous integration

| Workflow | Purpose | Reproduce locally |
| --- | --- | --- |
| [quality](.github/workflows/quality.yaml) | the hooks, the tests of the Rust code and of the two sites, and the binary built with its web UI | `task lint`, `task test`, `task build` |
| [coverage](.github/workflows/coverage.yaml) | test coverage report, not required | `task coverage` |
| [security](.github/workflows/security.yaml) | vulnerabilities and secrets in the code and the lockfiles, also daily, with the images of the last release | `trivy fs .` |
| [run-image](.github/workflows/run-image.yaml) | builds the run image and scans it, not required, on the pull requests that change it | `docker build --file runner-kubernetes/Dockerfile --tag fournil-run:dev .`, then `trivy image fournil-run:dev` |
| [tools-image](.github/workflows/tools-image.yaml) | builds the default tools image and scans it, not required, on the pull requests that change it | `docker build --tag fournil-tools:dev tools-image`, then `trivy image fournil-tools:dev` |
| [kubernetes](.github/workflows/kubernetes.yaml) | the Kubernetes runner's tests in a disposable cluster, not required, on the pull requests that change the runner, its manifests or its images | `task test:kubernetes` |
| [release](.github/workflows/release.yaml) | publishes every image from a `v*` tag, then the release page ([Releasing](#releasing)) | — |
| [codeql](.github/workflows/codeql.yaml) | static analysis of the web code and the workflows, not required, also weekly | — |
| [codeql-rust](.github/workflows/codeql-rust.yaml) | static analysis of the Rust code, not required, on the pull requests that change some, also weekly | — |
| [docs](.github/workflows/docs.yaml) | builds every version of the site, checking its links, and deploys it to GitHub Pages from `main` | `task docs:build` |
| [scorecard](.github/workflows/scorecard.yaml) | publishes the OpenSSF Scorecard results, never on a pull request | — |
| [renovate](.github/workflows/renovate.yaml) | opens the dependency update pull requests | — |

Merging requires every job of `quality` and `security`. `docs` runs only when the site, the logo or
its workflow changes, so it is never required, nor are `run-image`, `tools-image` and `kubernetes`,
which have a path filter too: read their result before merging. None covers [deploy/](deploy/), which
`task test:compose` tests in part. A red scheduled `security` run means a vulnerability
was published against a dependency, with no change of anyone's. CodeQL runs from these workflows
rather than the repository's default setup, which analyses the Rust code of every pull request,
changed or not; the two cannot be on together. `quality` and `coverage` build with line tables only
instead of full debuginfo, which makes their builds and caches smaller. The `renovate` workflow
needs the `RENOVATE_TOKEN` secret: a pull request opened with `GITHUB_TOKEN` triggers no CI. It
mounts the `uv` pinned in `mise.toml` into Renovate's container, where `mise lock` needs it to lock
`sqlfluff`'s dependencies.

## Submitting a change

- Commit subjects are short, imperative and lowercase, with an optional `area:` prefix.
- A pull request is green on CI and updates the documentation it affects.
- A pull request carries the label of its category in [.github/release.yaml](.github/release.yaml),
  which the release notes are sorted by, and `breaking` beside it when an operator must act on upgrade.

## Releasing

A release publishes every image of Fournil, for amd64 and arm64: `fournil`, `fournil-run`,
`fournil-tools` and `fournil-firewall`, under `ghcr.io/therealm-tech/`. The version lives in
[fournil/Cargo.toml](fournil/Cargo.toml), and only [scripts/release.sh](scripts/release.sh) changes it:
from an up-to-date `main`, it bumps the version, commits, tags `v<version>`, then asks before pushing.

```sh
task release -- app --minor
```

```sh
task release -- app 1.0.0-rc1
```

`--major`, `--minor` and `--patch` start from the committed version; a release candidate takes an
explicit version. `--dry-run` says what would happen and changes nothing.

[release](.github/workflows/release.yaml) refuses a tag that is not on `main` or that disagrees with
`fournil/Cargo.toml`, then builds, scans, pushes and attests each image, and never replaces one already
published: when a job fails, re-run the failed jobs alone within a week, or else release the next
version. A stable version then gets its release page, with notes generated from the labels of the pull
requests ([.github/release.yaml](.github/release.yaml)) since the last stable version, and the site is
deployed again; a release candidate gets neither. GitHub creates each package private: after the first
release, an administrator makes them public in the packages' settings.
