SELECT EXISTS(
    SELECT 1 FROM gateway_leases
    WHERE token_digest = $1 AND closed_at IS NULL
)
