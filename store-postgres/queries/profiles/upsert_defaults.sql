INSERT INTO
    profiles (
        id,
        workspace_id,
        budget_unit,
        per_ticket,
        attempts,
        daily,
        per_milestone,
        per_release
    )
VALUES ($1, $2, $3, $4::numeric, $5, $6::numeric, $7::numeric, $8::numeric)
ON CONFLICT (workspace_id) WHERE profile_name IS NULL DO UPDATE
    SET
        budget_unit = excluded.budget_unit,
        per_ticket = excluded.per_ticket,
        attempts = excluded.attempts,
        daily = excluded.daily,
        per_milestone = excluded.per_milestone,
        per_release = excluded.per_release,
        updated_at = now()
RETURNING id
