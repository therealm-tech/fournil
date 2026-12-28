INSERT INTO broker_access (
    run_id, token_digest, workspace_id, project_ids, forge, repository_path, issue
) VALUES ($1, $2, $3, $4, $5, $6, $7)
