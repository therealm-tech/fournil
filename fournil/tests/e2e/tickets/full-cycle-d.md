## Bug

`fournil_sandbox/e2e.py` defines `E2E_MARKER` as a plain module variable, so the type checker
accepts code that reassigns it, such as `e2e.E2E_MARKER = "other"`, although the marker is a
constant.

## Expected

pyright reports a reassignment of `E2E_MARKER` as an error.

## Fix

Annotate `E2E_MARKER` as `Final[str]`, importing `Final` from `typing`. Keep its value and the
module docstring as they are.

## Acceptance criteria

- `fournil_sandbox/e2e.py` declares `E2E_MARKER: Final[str]`, with the value it has.
- The existing tests still pass.
