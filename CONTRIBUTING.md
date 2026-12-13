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

## Running the tests

The code is a Cargo workspace: one crate per directory at the root, listed in
[Cargo.toml](Cargo.toml). The tests are unit tests beside the code, and need nothing but the
toolchain.

The whole suite, which must be green before a pull request:

```sh
task test
```

The tests whose path matches a filter:

```sh
task test -- lifecycle
```

The coverage, with its HTML report in `target/llvm-cov/html/`:

```sh
task coverage
```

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

`--no-verify` and `SKIP=` are not the fix: a red hook is a real finding. If a rule is wrong for this
repository, change its configuration in the same pull request and say why.

## Continuous integration

| Workflow | Purpose | Reproduce locally |
| --- | --- | --- |
| [quality](.github/workflows/quality.yaml) | the hooks and the tests | `task lint`, `task test` |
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
