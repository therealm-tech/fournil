-- Holds the connections of a workspace as they are while its repositories go from one to another.
SELECT id
FROM forge_connections
WHERE workspace_id = $1
ORDER BY id
FOR SHARE
