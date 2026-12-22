INSERT INTO
    model_providers (
        id,
        workspace_id,
        display_name,
        provider_kind,
        base_url,
        recipient,
        encapsulated_key,
        ciphertext,
        created_by
    )
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
