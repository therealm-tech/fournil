-- Those whose turn it is, and, sooner, those a forge refused a call since and those whose
-- repositories wait for them to serve again.
SELECT
    f.id,
    f.workspace_id,
    f.connection_kind,
    f.web_url,
    f.app_id,
    f.recipient,
    f.encapsulated_key,
    f.ciphertext
FROM forge_connections AS f
WHERE
    f.checked_at < $1
    OR (
        f.checked_at < $2
        AND (
            f.id = any($3)
            OR (
                f.unusable_reason IS NOT NULL
                AND EXISTS (
                    SELECT 1
                    FROM workspace_repositories AS r
                    WHERE r.connection_id = f.id AND r.detached_at IS NULL
                )
            )
        )
    )
ORDER BY f.checked_at, f.id
LIMIT $4
