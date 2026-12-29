-- The other context files pi reads, for the workspaces that guard AGENTS.md or CLAUDE.md. One
-- that removed both has chosen not to guard its agents' instructions.
UPDATE workspaces
SET
    sensitive_paths = sensitive_paths || ARRAY(
        SELECT added.glob
        FROM UNNEST(ARRAY['**/AGENTS.override.md', '**/AGENTS.MD', '**/CLAUDE.MD']) AS added (glob)
        WHERE added.glob != ALL(workspaces.sensitive_paths)
    )
WHERE sensitive_paths && ARRAY['**/AGENTS.md', '**/CLAUDE.md'];
