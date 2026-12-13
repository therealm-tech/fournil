# Contributing

Bug reports and feature requests go to the
[issue tracker](https://github.com/therealm-tech/fournil/issues); a vulnerability is reported
privately, as [SECURITY.md](SECURITY.md) describes. Pull requests are welcome.

## Development setup

[mise](https://mise.jdx.dev) installs every tool at the version pinned in [mise.toml](mise.toml).
Install it from its [getting-started page](https://mise.jdx.dev/getting-started.html). You also need
Git.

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

The repository holds no code, hence no test suite: `task lint` is the check. Code comes with its
tests.

## Pre-commit hooks

The hooks in [.pre-commit-config.yaml](.pre-commit-config.yaml) must pass before a commit is pushed.

```sh
task lint
```

```sh
pre-commit run yamllint --all-files
```

`--no-verify` and `SKIP=` are not the fix: a red hook is a real finding. If a rule is wrong for this
repository, change its configuration in the same pull request and say why.

## Continuous integration

| Workflow | Purpose | Reproduce locally |
| --- | --- | --- |
| [quality](.github/workflows/quality.yaml) | the hooks | `task lint` |
| [scorecard](.github/workflows/scorecard.yaml) | publishes the OpenSSF Scorecard results, never on a pull request | — |
| [renovate](.github/workflows/renovate.yaml) | opens the dependency update pull requests | — |

Merging requires every job of `quality`. CodeQL runs from the repository's default setup, with no
workflow file. The `renovate` workflow needs the `RENOVATE_TOKEN` secret: a pull request opened with
`GITHUB_TOKEN` triggers no CI.

## Submitting a change

- Commit subjects are short, imperative and lowercase, with an optional `area:` prefix.
- A pull request is green on CI and updates the documentation it affects.
