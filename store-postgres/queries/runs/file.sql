-- Whose quota it counts in is read here: a workspace deleted since frees no place.
INSERT INTO
    runs (
        run_id,
        workspace_id,
        quota_holder,
        forge,
        repository_path,
        issue,
        recipient,
        encapsulated_key,
        ciphertext,
        announcement,
        cause
    )
VALUES (
    $1,
    $2,
    coalesce((
        SELECT w.created_by FROM workspaces AS w
        WHERE w.id = $2
    ), $2),
    $3,
    $4,
    $5,
    $6,
    $7,
    $8,
    $9,
    $10
)
