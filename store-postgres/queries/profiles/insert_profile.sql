INSERT INTO
    profiles (
        id,
        workspace_id,
        profile_name,
        budget_unit,
        per_ticket,
        attempts,
        daily
    )
VALUES ($1, $2, $3, $4, $5::numeric, $6, $7::numeric)
RETURNING id
