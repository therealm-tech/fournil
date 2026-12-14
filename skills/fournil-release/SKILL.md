---
name: fournil-release
description: Make the release commit of a version and write its release note. Use when asked to release a version of the repository, bump its version or prepare a release commit.
---

# Making a release commit

The message gives the version to release and the pull requests merged since the previous
release. The working directory is the repository, on its default branch. Your commit is the
only thing kept from the run: a person reviews it in the release pull request and merges it,
then the merge commit is tagged and the repository's CI builds and publishes the artifacts from
the tag.

## The commit

1. Find what carries the version, for every ecosystem the repository uses, and set it to the
   version, with the ecosystem's own tool where there is one:
   - Rust: `cargo set-version <version>` when `cargo-edit` is installed, otherwise the
     `version` of each published crate, or of `[workspace.package]`;
   - npm, pnpm, Yarn: `npm version <version> --no-git-tag-version`, or the package manager's
     equivalent;
   - Python: `uv version <version>`, or the `version` of `pyproject.toml`;
   - Helm: the chart's `version` and `appVersion` in `Chart.yaml`;
   - anything else the repository documents, in its `README.md`, `CONTRIBUTING.md` or
     `Taskfile.yml`.

   A Go module, or a repository with no version written down, has nothing to bump.
2. Regenerate the lockfiles, and whatever else derives from the version, with the repository's
   own tools: `cargo update --workspace`, `npm install --package-lock-only`, `uv lock`,
   generated documentation.
3. When the repository keeps a `CHANGELOG.md`, add the version's entry in the format it already
   uses, from the pull requests in the message.
4. Run the repository's checks and tests, as its `CONTRIBUTING.md` or `Taskfile.yml` says. Fix
   what the bump broke; end with `failed` when they fail for another reason.
5. Commit everything in one commit, `release <version>`, on the branch checked out. With
   nothing to change, make it empty: `git commit --allow-empty -m "release <version>"`. Never
   tag, never push.

## The note

The note is published on the forge, to the project's users. It has sections from a fixed list:
`breaking_changes`, `features`, `fixes`, `dependencies` and `other`. Each line is one sentence
in plain text, for someone who uses the project rather than develops it, and lists the numbers
of the pull requests it comes from.

- Every pull request of the message appears in at least one line. Group the pull requests that
  make one change for a user into one line; put internal ones, such as CI or refactoring, under
  `other`.
- A line says nothing its pull requests do not show. Read their titles, labels and, when the
  title is unclear, the commits on the default branch.
- A line holds no line break, no Markdown heading and no HTML comment: links to the pull
  requests are added after it.
- A release with no pull request has an empty note.
