INSERT INTO
    webhooks (
        id,
        workspace_id,
        display_name,
        chat_kind,
        recipient,
        encapsulated_key,
        ciphertext,
        created_by
    )
VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
