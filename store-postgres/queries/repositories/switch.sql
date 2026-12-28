UPDATE workspace_repositories AS r
SET connection_id = moved.to_id
FROM unnest($1::uuid[], $2::uuid[], $3::uuid[]) AS moved (id, from_id, to_id)
WHERE
    r.id = moved.id
    AND r.connection_id = moved.from_id
    AND r.detached_at IS NULL
RETURNING r.id
