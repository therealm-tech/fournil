INSERT INTO observation_passes (kept_at)
VALUES ($1)
ON CONFLICT (single) DO UPDATE
    SET kept_at = excluded.kept_at
