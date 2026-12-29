-- The other context files pi reads, for the workspaces whose list holds the default glob of
-- AGENTS.md or CLAUDE.md. Any other list stays as its admin wrote it.
UPDATE workspaces
SET
    sensitive_paths = sensitive_paths || ARRAY(
        SELECT added.glob
        FROM UNNEST(ARRAY['**/AGENTS.override.md', '**/AGENTS.MD', '**/CLAUDE.MD']) AS added (glob)
        WHERE added.glob != ALL(workspaces.sensitive_paths)
    )
WHERE sensitive_paths && ARRAY['**/AGENTS.md', '**/CLAUDE.md'];
