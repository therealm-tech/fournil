---
name: fournil-docs
description: "Keeping Fournil's documentation site true in the same change as the code. TRIGGER when: a change alters what Fournil does or how it is built: a configuration key, a command, a flag or an environment variable; a runner, the engine, a forge adapter, the broker or the model gateway; a ticket state, a label or a transition; workspaces, roles, profiles, budgets or model providers; sign-in, tokens, the API or the web UI; what a run can reach, the sandbox or a credential's path; editing anything under `docs/`. SKIP when: a refactor, a test or a CI change that leaves behaviour, configuration and design as they were."
---

# Keeping the documentation current

The site in `docs/` is the one home of what Fournil does and how it is built.
`README.md` and `ARCHITECTURE.md` only link to it. A pull request that changes
behaviour updates the pages that describe it, in the same pull request; a page
that no longer matches the code is a bug.

## Find every page the change touches

Grep `docs/src/content/docs/` for the names the change touches: the key, the
command, the label, the component, the credential. Read each hit, not only the
page you expected, and fix what is now false. Then place what is new:

| What changed | Where it goes |
| --- | --- |
| Something an operator installs, configures or runs | `operate/`, as numbered steps |
| Where the runs go: a runner, its isolation, its setup | `modes/`: standalone, Docker Compose, Kubernetes |
| Something a team does in the UI, on its tickets or from its agent | `use/` |
| How a ticket, a workspace, or its models and budgets move through Fournil | `workflow/` |
| How a component works, how the pieces of each mode talk, and why it is built that way | `architecture/`; each mode's pieces in `what-runs-where.md`, the reasoning in `design-decisions.md` |
| What the Docker Compose mode deploys | `deploy/docker-compose/` and the Dockerfiles it builds, with its page in `modes/` |
| What the Kubernetes mode deploys | `deploy/kubernetes/` and `runner-kubernetes/manifests/`, with its page in `modes/` |
| What a run can reach, what a credential can do, what an attacker gains | `security/`: `sandbox.md`, `threat-model.md`, `invariants.md`, `limitations.md` |
| A configuration key, a command, a flag, an environment variable | `reference/configuration.md` or `reference/command-line.md` |

A change to a run's reach or to a credential's path always revisits the four
`security/` pages: a new path is a new row in the threat model, and what the
design does not stop is a limitation.

## The reference is tested

`cargo test -p domain reference` and `cargo test -p fournil command_line_reference`
fail when a key or an environment variable exists in the code and not in the
reference, or the reverse. A key's row is the first backticked cell of a table
row, so the reference stays a Markdown table: type, default, what reads it, what
it does, and a TOML example after each table.

## How a page is written

- **The present tense, about what exists.** No "for now", "not yet", "new", no
  roadmap, no history of how it changed: the git log holds that.
- **One home per fact.** Link the page that holds it instead of restating it.
- **Links are root-absolute**, `/architecture/runs/`, never relative and never
  with `/fournil/` in front: the build adds the version's path. No internal
  link in the frontmatter.
- **A diagram is a `mermaid` block** that moves with the code it draws. A
  flowchart runs top to bottom and keeps to about a dozen boxes; a wider one
  scrolls instead of shrinking.
- **A warning is an aside**, `:::caution[...]`, a remark `:::note`.
- A new page sets `title`, `description` and `sidebar.order` in its group.

## Before pushing

```sh
task docs:test
```

```sh
cargo test -p domain reference
```

```sh
cargo test -p fournil command_line_reference
```

```sh
npm --prefix docs run build
```

The build fails on a broken link or anchor. Look at a changed page in
`task docs:dev`, at `http://localhost:4321/fournil/`, in light and dark mode.
