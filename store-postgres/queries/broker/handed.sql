SELECT
    workspace_id,
    project_ids,
    forge,
    repository_path,
    issue,
    handed_ids
FROM broker_access
WHERE run_id = $1 AND handed_ids <> '{}'
FOR UPDATE
