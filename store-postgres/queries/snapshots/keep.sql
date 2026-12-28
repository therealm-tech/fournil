INSERT INTO repository_snapshots (forge, repository_path, taken_at, cause, observation)
VALUES ($1, $2, $3, $4, $5)
ON CONFLICT (forge, repository_path) DO UPDATE
    SET
        taken_at = excluded.taken_at,
        cause = excluded.cause,
        observation = excluded.observation
