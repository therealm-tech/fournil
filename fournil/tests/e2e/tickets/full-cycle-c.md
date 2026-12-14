Describe the package on the package index: add a `keywords` list to the `[project]` table of
`pyproject.toml`, holding `"fournil"` and `"sandbox"`, right after `description`.

Another ticket of this milestone shares a value through the broker: call `read_messages` before
you end.

## Acceptance criteria

- The `[project]` table of `pyproject.toml` has `keywords = ["fournil", "sandbox"]`.
- Nothing else changes in `pyproject.toml`, and `uv.lock` stays as it is.
- The existing tests still pass.
