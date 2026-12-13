# Security policy

## Reporting a vulnerability

Report it through GitHub's
[private vulnerability reporting](https://github.com/therealm-tech/fournil/security/advisories/new):
only you and the maintainers see the report.

Never open a public issue, pull request or discussion about a vulnerability: it would be disclosed
before it is fixed.

A useful report holds:

- the commit you found it on;
- the steps to reproduce;
- the impact as you see it.

## Supported versions

The default branch is the only supported version.

## Scope

In scope: the code and the workflows of this repository.

Out of scope:

- a vulnerability in a dependency that is already public: report it upstream;
- an attack that needs an already compromised host or account;
- scanner output with no path to exploitation.

## What happens next

Reports are handled on a best-effort basis.

1. The maintainers acknowledge the report.
2. They assess it.
3. A fix is prepared in the advisory's private fork.
4. The fix is merged into the default branch.
5. The advisory is published, with a CVE requested through GitHub when the impact warrants one, and
   you are credited unless you prefer otherwise.
