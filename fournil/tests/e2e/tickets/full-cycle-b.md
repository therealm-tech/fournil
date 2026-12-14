The module `fournil_sandbox/e2e.py` holds a single constant, `E2E_MARKER`. Set it to the string
`"{suffix}"`, the value the GitHub sandbox of this project sets in the ticket this one depends on.

## Acceptance criteria

- `fournil_sandbox/e2e.py` defines `E2E_MARKER = "{suffix}"`, and keeps its module docstring.
- A test that checks the value of `E2E_MARKER`, when there is one, expects the new value.
- The existing tests still pass.

Depends-on: {depends_on}
