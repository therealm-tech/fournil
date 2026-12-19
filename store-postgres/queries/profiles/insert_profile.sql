INSERT INTO
    profiles (
        id,
        workspace_id,
        profile_name,
        budget_unit,
        per_ticket,
        attempts,
        daily,
        per_milestone
    )
VALUES ($1, $2, $3, $4, $5::numeric, $6, $7::numeric, $8::numeric)
RETURNING id
