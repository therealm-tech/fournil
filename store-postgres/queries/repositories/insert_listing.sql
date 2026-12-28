INSERT INTO connection_repositories (connection_id, repository_path, administered)
SELECT
    $1 AS connection_id,
    listed.repository_path,
    listed.administered
FROM unnest($2::text[], $3::boolean[]) AS listed (repository_path, administered)
ON CONFLICT DO NOTHING
