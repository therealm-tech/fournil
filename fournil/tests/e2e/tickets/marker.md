The module `fournil_sandbox/e2e.py` holds a single constant, `E2E_MARKER`. Create the module when
it is missing, and set the constant to the string `"{suffix}"`.

## Acceptance criteria

- `fournil_sandbox/e2e.py` defines `E2E_MARKER = "{suffix}"`, with a module docstring, and
  nothing else.
- A test that checks the value of `E2E_MARKER`, when there is one, expects the new value.
- The existing tests still pass.
