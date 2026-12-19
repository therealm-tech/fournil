UPDATE model_providers
SET
    display_name = coalesce($3, display_name),
    base_url = coalesce($4, base_url),
    nonce = coalesce($5, nonce),
    ciphertext = coalesce($6, ciphertext),
    updated_at = now()
WHERE workspace_id = $1 AND id = $2
RETURNING id
