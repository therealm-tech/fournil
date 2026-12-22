SELECT web_url
FROM forge_connections
WHERE workspace_id = $1 AND id = $2
FOR UPDATE
