SELECT pg_advisory_xact_lock(k.id)
FROM unnest($1::bigint[]) AS k (id)
