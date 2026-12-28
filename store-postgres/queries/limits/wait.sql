-- For each count at its limit, the seconds until the oldest attempt that fills it expires.
WITH ranked AS (
    SELECT
        count_key,
        expires_at,
        row_number() OVER (PARTITION BY count_key ORDER BY expires_at DESC) AS place
    FROM counted_attempts
    WHERE count_key = any($1::bytea[]) AND expires_at > statement_timestamp()
)

SELECT max(extract(EPOCH FROM r.expires_at - statement_timestamp()))::float8 AS wait
FROM unnest($1::bytea[], $2::bigint[]) AS c (count_key, most)
INNER JOIN ranked AS r ON c.count_key = r.count_key AND c.most = r.place
