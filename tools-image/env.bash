# shellcheck shell=bash
# The BASH_ENV of an agent's commands: bash reads it before each one, which then runs with the
# tools and the variables the repository declares for mise.

# mise starts bash itself for some configurations, which would read this file without end.
unset BASH_ENV
if command -v mise >/dev/null 2>&1; then
  eval "$(mise env --shell bash)"
fi
