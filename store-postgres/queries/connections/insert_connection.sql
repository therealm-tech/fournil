INSERT INTO
    forge_connections (
        id,
        workspace_id,
        display_name,
        connection_kind,
        web_url,
        recipient,
        encapsulated_key,
        ciphertext,
        account_name,
        scopes,
        expires_at,
        checked_at,
        created_by,
        app_id,
        unusable_reason
    )
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
