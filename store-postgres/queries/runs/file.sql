INSERT INTO
    runs (
        run_id,
        workspace_id,
        forge,
        repository_path,
        issue,
        recipient,
        encapsulated_key,
        ciphertext,
        announcement,
        cause
    )
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
