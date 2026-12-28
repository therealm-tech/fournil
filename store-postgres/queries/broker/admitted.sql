SELECT
    run_id,
    workspace_id,
    project_ids,
    forge,
    repository_path,
    issue
FROM broker_grants
WHERE token_digest = $1
