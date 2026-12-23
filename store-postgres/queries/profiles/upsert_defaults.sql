INSERT INTO
    profiles (
        id,
        workspace_id,
        budget_unit,
        per_ticket,
        attempts,
        daily
    )
VALUES ($1, $2, $3, $4::numeric, $5, $6::numeric)
ON CONFLICT (workspace_id) WHERE profile_name IS NULL DO UPDATE
    SET
        budget_unit = excluded.budget_unit,
        per_ticket = excluded.per_ticket,
        attempts = excluded.attempts,
        daily = excluded.daily,
        updated_at = now()
RETURNING id
