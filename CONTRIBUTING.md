# Contributing

Bug reports and feature requests go to the
[issue tracker](https://github.com/therealm-tech/fournil/issues); a vulnerability is reported
privately, as [SECURITY.md](SECURITY.md) describes. Pull requests are welcome.

## Development setup

[mise](https://mise.jdx.dev) installs every tool at the version pinned in [mise.toml](mise.toml),
the Rust toolchain included. Install it from its
[getting-started page](https://mise.jdx.dev/getting-started.html). You also need Git.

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

The setup works when the hooks pass on the whole repository:

```sh
task lint
```

### The web UI

The single-page app is in [ui/web/](ui/web/), with its dependencies pinned in
[package-lock.json](ui/web/package-lock.json); `task setup` installs them. To work on it with hot
reload, against a fake API serving the sample data of [ui/web/src/fake/](ui/web/src/fake/):

```sh
task web:dev
```

To work on it against a running `fournil ui`, at `FOURNIL_UI_URL` or `http://127.0.0.1:8080`:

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

`task build` builds the UI into `ui/web/dist`, then the binary with it embedded, and fails if the
UI is missing. A plain `cargo build` without `ui/web/dist` still compiles: its UI is a page saying
it was not built.

## Running the tests

The code is a Cargo workspace: one crate per directory at the root, listed in
[Cargo.toml](Cargo.toml). The tests are unit tests beside the code; apart from those against a
real forge or the real `claude` CLI, below, they need nothing but the toolchain and Git.

The whole suite, which must be green before a pull request:

```sh
task test
```

The tests whose path matches a filter:

```sh
task test -- lifecycle
```

`task test` runs the web UI's tests too, with Vitest and Testing Library against the fake API. Those
whose name matches a filter:

```sh
task web:test -- -t "partial"
```

The coverage, with the HTML reports in `target/llvm-cov/html/` and `ui/web/coverage/`:

```sh
task coverage
```

The tests of the GitHub adapter against a real repository,
[therealm-tech/fournil-sandbox](https://github.com/therealm-tech/fournil-sandbox), are ignored by
default and run one at a time. They need the private key of a GitHub App installed on it, read
from `~/.config/fournil/github-app.pem` unless `FOURNIL_SANDBOX_GITHUB_PRIVATE_KEY_FILE` names
another file; `FOURNIL_SANDBOX_GITHUB_APP_ID` and `FOURNIL_SANDBOX_GITHUB_REPO` point them at
another app or repository. They create issues, labels, milestones, branches, pull requests and
releases, and remove them, failed or not; their issues are closed as not planned, since deleting
one takes the repository's admin. Two of them wait for a CI run on the sandbox, about ten minutes
in all:

```sh
task test:sandbox:github
```

The tests of the GitLab adapter against a real project,
[gleroy/fournil-sandbox](https://gitlab.com/gleroy/fournil-sandbox), are ignored by default and
run one at a time. They need a token with the `api` scope and the Owner role on it in
`GITLAB_TOKEN`; `FOURNIL_SANDBOX_GITLAB_URL` and `FOURNIL_SANDBOX_GITLAB_PROJECT` point them at
another instance or project. They create issues, labels, milestones, branches, merge requests,
pipelines, tags and releases, and delete them, failed or not. One of them waits for a CI run on the
sandbox, about a minute:

```sh
task test:sandbox:gitlab
```

The tests that run the real `claude` CLI cost money, so `task test` leaves them out. They run on
their own, with a model provider credential in `ANTHROPIC_API_KEY` or `CLAUDE_CODE_OAUTH_TOKEN`
(`claude setup-token` prints one), on a small model and a budget of a few cents:

```sh
task test:engine
```

The end-to-end tests run `fournil run` on both sandboxes with the real `claude` CLI, so they cost
money too and `task test` leaves them out. Each one files a ticket in a milestone of its own,
labels it `fournil::ready` as a person, and follows it: on each forge, a ticket goes through the
spec check, the author, CI and the reviewer to a merged pull request, then its milestone is
released: the releaser's pull request, merged as a person, gets its tag and its forge release; a
test that passes for the author but fails in CI goes back to the author; and a question the spec
check asks is answered and the ticket resumes. Each test then stops fournil with `SIGTERM` and
removes the milestones, issues, pull requests, branches, releases and tags it created, failed or
not; the commits merged on a sandbox's default branch stay. They need, beside the settings of the adapter tests above:

- a model provider credential in `ANTHROPIC_API_KEY` or `CLAUDE_CODE_OAUTH_TOKEN`, which fournil
  passes to the agents;
- a person's GitHub token with write access to the GitHub sandbox in `FOURNIL_E2E_GITHUB_TOKEN`,
  `gh auth token` by default, since fournil ignores a `fournil::ready` that a bot applied;
- `git`, `mise` and `claude` on the `PATH`.

The agents run on `claude-haiku-5-5` unless `FOURNIL_E2E_MODEL` names another model, with a budget
of one dollar per ticket and per release unless `FOURNIL_E2E_TICKET_BUDGET` sets another. A test
waits for agents and CI runs, from ten minutes to half an hour; one that fails keeps fournil's
state directory, `fournil.log` included, and prints where:

```sh
task test:e2e
```

The tests of one forge only:

```sh
task test:e2e -- gitlab
```

With `FOURNIL_E2E_UI=1`, a test also starts `fournil ui` on the same configuration, on a free
loopback port with no login, and prints its URL as it starts, to follow fournil in a browser; the
UI stops with the test, and its log is `fournil-ui.log` beside `fournil.log`. The task builds the
web UI first, and a test asked for the UI refuses to start without that build:

```sh
FOURNIL_E2E_UI=1 task test:e2e:full
```

The full cycle is one test, which `task test:e2e` leaves out: it plays a whole milestone cycle on
one fournil project across both sandboxes, with the broker on. On GitHub, two tickets run side by
side: one merges and shares a value through the broker, the other touches `pyproject.toml`, a
sensitive path, and is handed to a person, who turns it down. A GitLab ticket that depends on the
first waits in `blocked` until it merges, and a fix in the next GitHub milestone waits until the
person closes the first one. Three releases follow, the second GitHub one only once the first is
tagged. It needs the same settings and credentials as the other end-to-end tests, takes one to two
hours, and costs up to $7: four tickets and three releases at one dollar each, the daily cap of
its configuration.

```sh
task test:e2e:full
```

Only one end-to-end run at a time per sandbox: two `fournil run` on the same repository take each
other's tickets. Before creating anything, the full cycle checks the credentials and tools, then
refuses to start while a sandbox has an open issue labelled `fournil::*`, an open pull request on
a `fournil/*` branch, an open milestone, or a default branch whose CI is not green, and lists what
it found.

Each run works in milestones of its own, `0.N.0` and `0.N.1` with `N` the minutes since the epoch,
and closes its issues, pull requests and milestones once over, but keeps its tags and releases: a
release lists the pull requests merged since the previous tag, all of them when there is none, so
the kept tags bound the next run's notes. The checks on what fournil controls fail the test; what
the model decides, such as sharing a fact through the broker or sorting a line into a section, only
warns. Whether it passes or not, the full cycle keeps its state directory and writes `report.md`
there, with each ticket's states, attempts and cost, each release's note, the cost by role, the
duration of each step, the warnings and the failed checks, and prints its path. Beside it,
`observations.json` holds what the test saw on the forges: with `events.jsonl`, it is what the
offline tests in `fournil/tests/e2e/full_cycle/tests.rs` judge, from the fixtures of a passing run
in `fournil/tests/e2e/fixtures/`.

A new behaviour comes with its tests, a fix with the test that would have caught it. A test reads
as given, when, then, and its name states the behaviour. The ports of the `domain` crate have
generated mocks behind its `mock` feature: a crate testing against a port adds
`domain = { path = "../domain", features = ["mock"] }` to its `[dev-dependencies]` and uses
`MockTickets`, `MockRunner` and the like.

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

`--no-verify` and `SKIP=` are not the fix: a red hook is a real finding. If a rule is wrong for this
repository, change its configuration in the same pull request and say why.

## Continuous integration

| Workflow | Purpose | Reproduce locally |
| --- | --- | --- |
| [quality](.github/workflows/quality.yaml) | the hooks, the tests, and the binary built with its web UI | `task lint`, `task test`, `task build` |
| [coverage](.github/workflows/coverage.yaml) | test coverage report, not required | `task coverage` |
| [security](.github/workflows/security.yaml) | vulnerabilities and secrets in the code and the lockfiles, also daily | `trivy fs .` |
| [scorecard](.github/workflows/scorecard.yaml) | publishes the OpenSSF Scorecard results, never on a pull request | — |
| [renovate](.github/workflows/renovate.yaml) | opens the dependency update pull requests | — |

Merging requires every job of `quality` and `security`. A red scheduled `security` run means a
vulnerability was published against a dependency, with no change of anyone's. CodeQL runs from the
repository's default setup, with no workflow file. The `renovate` workflow needs the `RENOVATE_TOKEN` secret: a pull request opened with
`GITHUB_TOKEN` triggers no CI.

## Submitting a change

- Commit subjects are short, imperative and lowercase, with an optional `area:` prefix.
- A pull request is green on CI and updates the documentation it affects.
