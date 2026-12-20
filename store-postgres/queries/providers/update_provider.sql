UPDATE model_providers
SET
    display_name = coalesce($3, display_name),
    base_url = coalesce($4, base_url),
    recipient = coalesce($5, recipient),
    encapsulated_key = coalesce($6, encapsulated_key),
    ciphertext = coalesce($7, ciphertext),
    nonce = CASE WHEN $7 IS NULL THEN nonce END,
    updated_at = now()
WHERE workspace_id = $1 AND id = $2
RETURNING id
