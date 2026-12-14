The module `fournil_sandbox/e2e.py` holds a single constant, `E2E_MARKER`. Set it to the string
`"{suffix}"`.

The GitLab sandbox of this project sets its own marker in a ticket of its own. Once the change is
done, share the new value of `E2E_MARKER` with the other tickets of the project through
`broadcast`, in one sentence.

## Acceptance criteria

- `fournil_sandbox/e2e.py` defines `E2E_MARKER = "{suffix}"`, and keeps its module docstring.
- A test that checks the value of `E2E_MARKER`, when there is one, expects the new value.
- The existing tests still pass.
- The new value was shared through `broadcast`.
