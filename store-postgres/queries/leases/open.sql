INSERT INTO
    gateway_leases (
        run_id,
        token_digest,
        provider_kind,
        base_url,
        model_name,
        prices,
        recipient,
        encapsulated_key,
        ciphertext,
        budget_usd,
        budget_id,
        budget_day,
        used_usd,
        reserved_usd
    )
VALUES (
    $1,
    $2,
    $3,
    $4,
    $5,
    $6::jsonb,
    $7,
    $8,
    $9,
    $10::numeric,
    $11::uuid,
    $12::date,
    CASE WHEN $6 IS NOT NULL THEN 0 END,
    CASE WHEN $6 IS NOT NULL THEN 0 END
)
