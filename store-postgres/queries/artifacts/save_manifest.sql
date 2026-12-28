INSERT INTO run_manifests (run_id, forge, repository_path, issue, started_at, manifest)
VALUES ($1, $2, $3, $4, $5, $6)
ON CONFLICT (run_id) DO UPDATE SET manifest = excluded.manifest
